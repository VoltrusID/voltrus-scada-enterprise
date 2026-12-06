//! Energy per work order: allocation of metered energy to the orders that
//! ran, from raw counter samples.
//!
//! The range is cut into elementary slices at every order start, end, pause
//! and resume, every tariff band edge and every demand interval edge. In a
//! slice, each meter's energy is `E(b) − E(a)` of its monotonic counter
//! (linear between the samples around `a` and `b`) and is given to:
//!
//! * the orders running in that slice on the lines the meter feeds, split by
//!   the line's [`Rule`];
//! * otherwise the line's **paused** energy (between two segments of one
//!   order), its **changeover** energy (between two orders less than
//!   `changeover_max_secs` apart, credited to the next order but never added
//!   to its kWh) or its **idle** energy.
//!
//! Nothing is hidden: for every meter, orders + paused + changeover + idle add
//! up to what the meter counted. Meter gaps are not silently filled: energy
//! read across a gap longer than the meter's `max_gap_secs` is counted as
//! `kwh_estimated` (it is the counter difference spread evenly over the gap)
//! and time with no samples on one side at all is `missing_secs` with no
//! energy. An order with either is flagged.

use std::collections::{BTreeMap, HashMap};

use serde::Serialize;

use crate::energy::counter::Point;

use super::tou::TouTariff;

/// How a meter that feeds several lines (or several orders at once) is split.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Equal shares among the orders running at that moment: over an order's
    /// life this is its runtime share.
    #[default]
    Runtime,
    /// Shares in proportion to each running order's production rate
    /// ((good + reject) ÷ its runtime). Equal shares when no quantities are known.
    Quantity,
    /// Fixed shares per line (the meter mapping's weight), whether the line runs
    /// or not; a line that is not running gets its share as idle.
    Fixed,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Rule::Runtime => "runtime",
            Rule::Quantity => "quantity",
            Rule::Fixed => "fixed",
        }
    }

    pub fn parse(s: &str) -> Option<Rule> {
        match s {
            "runtime" => Some(Rule::Runtime),
            "quantity" => Some(Rule::Quantity),
            "fixed" => Some(Rule::Fixed),
            _ => None,
        }
    }
}

/// One meter: monotonic counter points already in kWh (multiplier applied).
#[derive(Debug, Clone)]
pub struct MeterSeries {
    pub meter_id: i64,
    pub points: Vec<Point>,
    pub max_gap_secs: i64,
    /// `(line_id, weight)`: the lines this meter feeds. Weights matter for
    /// [`Rule::Fixed`] and for splitting idle energy; 1.0 is the default.
    pub lines: Vec<(i64, f64)>,
}

#[derive(Debug, Clone)]
pub struct OrderInput {
    pub order_id: i64,
    pub line_id: i64,
    /// Running windows `[start, end)`, sorted, not overlapping.
    pub segments: Vec<(i64, i64)>,
    pub qty_good: f64,
    pub qty_reject: f64,
}

#[derive(Debug, Clone)]
pub struct LineParams {
    pub line_id: i64,
    pub rule: Rule,
    /// Gaps between two orders up to this long are changeover, longer ones idle.
    pub changeover_max_secs: i64,
}

#[derive(Debug, Clone)]
pub struct Params<'a> {
    pub from: i64,
    pub to: i64,
    /// Tariff of each line (lines without one get no cost).
    pub tariffs: HashMap<i64, &'a TouTariff>,
    /// Demand interval for peak kW (900 s = 15 min, clock aligned).
    pub demand_secs: i64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct BandUse {
    pub kwh: f64,
    pub cost: f64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct OrderEnergy {
    pub order_id: i64,
    pub kwh: f64,
    /// Part of `kwh` read across a meter gap (spread evenly over the gap).
    pub kwh_estimated: f64,
    /// Running time with no meter samples on one side: energy unknown.
    pub missing_secs: i64,
    /// Running time inside a meter gap.
    pub gap_secs: i64,
    pub runtime_secs: i64,
    /// Highest average kW over one demand interval while the order ran.
    pub peak_kw: Option<f64>,
    pub cost: Option<f64>,
    pub bands: BTreeMap<String, BandUse>,
    /// Energy between the order's own segments (paused), not in `kwh`.
    pub paused_kwh: f64,
    /// Changeover energy just before this order, not in `kwh`.
    pub changeover_kwh: f64,
    pub changeover_cost: Option<f64>,
    /// Meter resets seen while the order ran (one sample step lost each).
    pub resets: u32,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct LineEnergy {
    pub line_id: i64,
    pub order_kwh: f64,
    pub paused_kwh: f64,
    pub changeover_kwh: f64,
    pub idle_kwh: f64,
    pub idle_cost: Option<f64>,
    pub changeover_cost: Option<f64>,
    pub kwh_estimated: f64,
    pub missing_secs: i64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct MeterCheck {
    pub meter_id: i64,
    /// What the counter shows over the range (known part).
    pub metered_kwh: f64,
    /// Orders + paused + changeover + idle; equals `metered_kwh`.
    pub allocated_kwh: f64,
    pub kwh_estimated: f64,
    pub missing_secs: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Allocation {
    pub orders: Vec<OrderEnergy>,
    pub lines: Vec<LineEnergy>,
    pub meters: Vec<MeterCheck>,
}

/// Counter value at `t` and whether it was read across a gap. `None` outside
/// the samples.
fn value_at(points: &[Point], t: i64) -> Option<f64> {
    let idx = points.partition_point(|p| p.ts < t);
    if let Some(p) = points.get(idx)
        && p.ts == t
    {
        return Some(p.value);
    }
    if idx == 0 || idx >= points.len() {
        return None;
    }
    let (a, b) = (points[idx - 1], points[idx]);
    let f = (t - a.ts) as f64 / (b.ts - a.ts) as f64;
    Some(a.value + (b.value - a.value) * f)
}

/// Energy of one meter in `[a, b)`: (kWh known, kWh across gaps, seconds
/// across gaps, seconds without data, resets).
fn slice_energy(m: &MeterSeries, gaps: &[(i64, i64)], a: i64, b: i64) -> (f64, f64, i64, i64, u32) {
    let (Some(first), Some(last)) = (m.points.first(), m.points.last()) else {
        return (0.0, 0.0, 0, b - a, 0);
    };
    let lo = a.max(first.ts);
    let hi = b.min(last.ts);
    if lo >= hi {
        return (0.0, 0.0, 0, b - a, 0);
    }
    let missing = (b - a) - (hi - lo);
    let kwh =
        (value_at(&m.points, hi).unwrap_or(0.0) - value_at(&m.points, lo).unwrap_or(0.0)).max(0.0);
    let mut est = 0.0;
    let mut gap_secs = 0;
    let gi = gaps.partition_point(|g| g.1 <= lo);
    for g in &gaps[gi..] {
        if g.0 >= hi {
            break;
        }
        let (s, e) = (g.0.max(lo), g.1.min(hi));
        if s < e {
            gap_secs += e - s;
            est += (value_at(&m.points, e).unwrap_or(0.0) - value_at(&m.points, s).unwrap_or(0.0))
                .max(0.0);
        }
    }
    let i0 = m.points.partition_point(|p| p.ts <= lo);
    let i1 = m.points.partition_point(|p| p.ts <= hi);
    let resets = m.points[i0..i1].iter().filter(|p| p.reset).count() as u32;
    (kwh, est, gap_secs, missing, resets)
}

fn meter_gaps(m: &MeterSeries) -> Vec<(i64, i64)> {
    m.points
        .windows(2)
        .filter(|w| w[1].ts - w[0].ts > m.max_gap_secs)
        .map(|w| (w[0].ts, w[1].ts))
        .collect()
}

/// What a line is doing in a slice that no order of it runs in.
enum LineIdle {
    /// Between two segments of this order.
    Paused(usize),
    /// Before this order, within the changeover limit of the previous one.
    Changeover(usize),
    Idle,
}

pub fn allocate(
    meters: &[MeterSeries],
    orders: &[OrderInput],
    lines: &[LineParams],
    p: &Params<'_>,
) -> Allocation {
    let (from, to) = (p.from, p.to);
    let mut out = Allocation {
        orders: orders
            .iter()
            .map(|o| OrderEnergy {
                order_id: o.order_id,
                ..Default::default()
            })
            .collect(),
        lines: lines
            .iter()
            .map(|l| LineEnergy {
                line_id: l.line_id,
                ..Default::default()
            })
            .collect(),
        meters: meters
            .iter()
            .map(|m| MeterCheck {
                meter_id: m.meter_id,
                ..Default::default()
            })
            .collect(),
    };
    if to <= from {
        return out;
    }
    let line_idx: HashMap<i64, usize> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| (l.line_id, i))
        .collect();

    // Breakpoints.
    let mut cuts = vec![from, to];
    for o in orders {
        for &(s, e) in &o.segments {
            cuts.extend([s, e].into_iter().filter(|t| *t > from && *t < to));
        }
    }
    for t in p.tariffs.values() {
        cuts.extend(t.boundaries(from, to));
    }
    let demand = p.demand_secs.max(60);
    let mut d = (from.div_euclid(demand) + 1) * demand;
    while d < to {
        cuts.push(d);
        d += demand;
    }
    cuts.sort_unstable();
    cuts.dedup();

    let runtime: Vec<i64> = orders
        .iter()
        .map(|o| o.segments.iter().map(|(s, e)| e - s).sum::<i64>())
        .collect();
    let rate: Vec<f64> = orders
        .iter()
        .zip(&runtime)
        .map(|(o, &rt)| {
            if rt > 0 {
                (o.qty_good + o.qty_reject).max(0.0) / rt as f64
            } else {
                0.0
            }
        })
        .collect();
    // Orders of each line sorted by first start, for paused/changeover.
    let mut by_line: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, o) in orders.iter().enumerate() {
        if !o.segments.is_empty() {
            by_line.entry(o.line_id).or_default().push(i);
        }
    }
    for v in by_line.values_mut() {
        v.sort_by_key(|&i| orders[i].segments[0].0);
    }
    let gaps: Vec<Vec<(i64, i64)>> = meters.iter().map(meter_gaps).collect();
    // Per order, kWh per demand interval and seconds it ran in it.
    let mut demand_acc: Vec<HashMap<i64, (f64, i64)>> = vec![HashMap::new(); orders.len()];
    let price = |line: i64, t: i64| p.tariffs.get(&line).map(|tt| tt.band_at(t));

    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let running: Vec<usize> = orders
            .iter()
            .enumerate()
            .filter(|(_, o)| o.segments.iter().any(|&(s, e)| s <= a && b <= e))
            .map(|(i, _)| i)
            .collect();
        for &i in &running {
            let oe = &mut out.orders[i];
            oe.runtime_secs += b - a;
            demand_acc[i].entry(a.div_euclid(demand)).or_default().1 += b - a;
        }
        // Per order, the longest gap and missing time of any of its meters in
        // this slice (several meters with the same outage count once).
        let mut slice_flags: HashMap<usize, (i64, i64)> = HashMap::new();
        for (mi, m) in meters.iter().enumerate() {
            let (kwh, est, gap_secs, missing, resets) = slice_energy(m, &gaps[mi], a, b);
            let mc = &mut out.meters[mi];
            mc.metered_kwh += kwh;
            mc.kwh_estimated += est;
            mc.missing_secs += missing;
            let est_frac = if kwh > 0.0 { est / kwh } else { 0.0 };
            let line_ids: Vec<i64> = m.lines.iter().map(|l| l.0).collect();
            let total_w: f64 = m.lines.iter().map(|l| l.1.max(0.0)).sum::<f64>().max(1e-12);
            // Shares: (order index or line idle, kWh).
            let mut give: Vec<(Option<usize>, i64, f64)> = Vec::new();
            let here: Vec<usize> = running
                .iter()
                .copied()
                .filter(|&i| line_ids.contains(&orders[i].line_id))
                .collect();
            // The rule of the first line decides for a shared meter (lines
            // sharing a meter should use the same rule; the report warns).
            let rule = m
                .lines
                .first()
                .and_then(|l| line_idx.get(&l.0))
                .map(|&li| lines[li].rule)
                .unwrap_or_default();
            match rule {
                Rule::Fixed => {
                    for &(lid, wgt) in &m.lines {
                        let share = kwh * wgt.max(0.0) / total_w;
                        let on: Vec<usize> = here
                            .iter()
                            .copied()
                            .filter(|&i| orders[i].line_id == lid)
                            .collect();
                        if on.is_empty() {
                            give.push((None, lid, share));
                        } else {
                            for &i in &on {
                                give.push((Some(i), lid, share / on.len() as f64));
                            }
                        }
                    }
                }
                Rule::Runtime | Rule::Quantity => {
                    if here.is_empty() {
                        for &(lid, wgt) in &m.lines {
                            give.push((None, lid, kwh * wgt.max(0.0) / total_w));
                        }
                    } else {
                        let weights: Vec<f64> =
                            if rule == Rule::Quantity && here.iter().any(|&i| rate[i] > 0.0) {
                                here.iter().map(|&i| rate[i]).collect()
                            } else {
                                vec![1.0; here.len()]
                            };
                        let sum: f64 = weights.iter().sum::<f64>().max(1e-12);
                        for (k, &i) in here.iter().enumerate() {
                            give.push((Some(i), orders[i].line_id, kwh * weights[k] / sum));
                        }
                    }
                }
            }
            for (who, lid, share) in give {
                mc_add(&mut out.meters[mi], share);
                let band = price(lid, a);
                let cost = band.map(|bd| share * bd.rate);
                let li = line_idx.get(&lid).copied();
                match who {
                    Some(i) => {
                        let oe = &mut out.orders[i];
                        oe.kwh += share;
                        oe.kwh_estimated += share * est_frac;
                        if let Some(bd) = band {
                            let u = oe.bands.entry(bd.name.clone()).or_default();
                            u.kwh += share;
                            u.cost += share * bd.rate;
                            *oe.cost.get_or_insert(0.0) += share * bd.rate;
                        }
                        let f = slice_flags.entry(i).or_insert((0, 0));
                        f.0 = f.0.max(gap_secs);
                        f.1 = f.1.max(missing);
                        oe.resets += resets;
                        demand_acc[i].entry(a.div_euclid(demand)).or_default().0 += share;
                        if let Some(li) = li {
                            out.lines[li].order_kwh += share;
                            out.lines[li].kwh_estimated += share * est_frac;
                            out.lines[li].missing_secs += missing;
                        }
                    }
                    None => {
                        let state = by_line
                            .get(&lid)
                            .map(|v| classify(v, orders, lines.get(li.unwrap_or(usize::MAX)), a, b))
                            .unwrap_or(LineIdle::Idle);
                        match state {
                            LineIdle::Paused(i) => {
                                out.orders[i].paused_kwh += share;
                                if let Some(li) = li {
                                    out.lines[li].paused_kwh += share;
                                }
                            }
                            LineIdle::Changeover(i) => {
                                let oe = &mut out.orders[i];
                                oe.changeover_kwh += share;
                                if let Some(c) = cost {
                                    *oe.changeover_cost.get_or_insert(0.0) += c;
                                }
                                if let Some(li) = li {
                                    out.lines[li].changeover_kwh += share;
                                    if let Some(c) = cost {
                                        *out.lines[li].changeover_cost.get_or_insert(0.0) += c;
                                    }
                                }
                            }
                            LineIdle::Idle => {
                                if let Some(li) = li {
                                    out.lines[li].idle_kwh += share;
                                    if let Some(c) = cost {
                                        *out.lines[li].idle_cost.get_or_insert(0.0) += c;
                                    }
                                }
                            }
                        }
                        if let Some(li) = li {
                            out.lines[li].kwh_estimated += share * est_frac;
                        }
                    }
                }
            }
        }
        for (i, (gap, missing)) in slice_flags {
            out.orders[i].gap_secs += gap;
            out.orders[i].missing_secs += missing;
        }
    }
    for (i, oe) in out.orders.iter_mut().enumerate() {
        oe.peak_kw = demand_acc[i]
            .values()
            .filter(|(_, secs)| *secs >= 60)
            .map(|(kwh, secs)| kwh * 3600.0 / *secs as f64)
            .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))));
    }
    out
}

fn mc_add(mc: &mut MeterCheck, kwh: f64) {
    mc.allocated_kwh += kwh;
}

fn classify(
    line_orders: &[usize],
    orders: &[OrderInput],
    line: Option<&LineParams>,
    a: i64,
    b: i64,
) -> LineIdle {
    // Inside one order's span (between its segments): paused.
    for &i in line_orders {
        let segs = &orders[i].segments;
        if segs[0].0 <= a && b <= segs[segs.len() - 1].1 {
            return LineIdle::Paused(i);
        }
    }
    let max = line.map(|l| l.changeover_max_secs).unwrap_or(0);
    let prev_end = line_orders
        .iter()
        .map(|&i| orders[i].segments.last().unwrap().1)
        .filter(|&e| e <= a)
        .max();
    let next = line_orders
        .iter()
        .copied()
        .filter(|&i| orders[i].segments[0].0 >= b)
        .min_by_key(|&i| orders[i].segments[0].0);
    match (prev_end, next) {
        (Some(pe), Some(n)) if orders[n].segments[0].0 - pe <= max => LineIdle::Changeover(n),
        _ => LineIdle::Idle,
    }
}
