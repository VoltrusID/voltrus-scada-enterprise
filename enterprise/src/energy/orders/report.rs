//! The per-order energy report: historian → allocation → rows with cost,
//! kWh per good unit, CO2 and a comparison with the product's baseline.
//! Always computed from the raw historian samples, so it can be recomputed
//! at any time and changes when late data or a corrected order arrives.

use std::collections::{BTreeMap, HashMap};

use anyhow::Result;
use serde::Serialize;
use voltrus::storage::Storage;

use crate::energy::counter::{CounterUnwrapper, Point};

use super::alloc::{self, BandUse, LineParams, MeterSeries, OrderInput, Params};
use super::store::{self, WoLine, WoMeter, WoOrder};
use super::tou::TouTariff;

/// Longest report range.
pub const MAX_RANGE_SECS: i64 = 31 * 86_400 + 3600;
/// Samples read beyond the range to find the counter at its edges.
const EDGE_SECS: i64 = 3600;
/// Samples closer together than this are thinned (the report needs no more).
const THIN_SECS: i64 = 10;

#[derive(Debug, Clone, Serialize)]
pub struct OrderRow {
    pub id: i64,
    pub ext_id: String,
    pub line_id: i64,
    pub line: String,
    pub product: String,
    pub source: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub running: bool,
    pub runtime_secs: i64,
    pub qty_good: f64,
    pub qty_reject: f64,
    pub unit: String,
    pub kwh: f64,
    pub kwh_per_good_unit: Option<f64>,
    pub peak_kw: Option<f64>,
    pub cost: Option<f64>,
    pub currency: Option<String>,
    pub bands: BTreeMap<String, BandUse>,
    pub co2_kg: Option<f64>,
    pub paused_kwh: f64,
    pub changeover_kwh: f64,
    pub changeover_cost: Option<f64>,
    pub baseline_kwh_per_unit: Option<f64>,
    /// `configured` or `best_order` (lowest kWh per good unit of the
    /// product's clean, finished orders in the report).
    pub baseline_source: Option<&'static str>,
    pub vs_baseline_pct: Option<f64>,
    /// `ok`, `estimated` (part read across a meter gap) or `incomplete`
    /// (meter data missing for part of the run, or no meter).
    pub quality: &'static str,
    pub flags: Vec<&'static str>,
    pub kwh_estimated: f64,
    pub gap_secs: i64,
    pub missing_secs: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LineRow {
    pub id: i64,
    pub name: String,
    pub unit: String,
    pub currency: Option<String>,
    pub order_kwh: f64,
    pub paused_kwh: f64,
    pub changeover_kwh: f64,
    pub changeover_cost: Option<f64>,
    pub idle_kwh: f64,
    pub idle_cost: Option<f64>,
    pub co2_kg: Option<f64>,
    pub orders: usize,
    pub qty_good: f64,
    pub kwh_per_good_unit: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MeterRow {
    pub id: i64,
    pub name: String,
    pub metered_kwh: f64,
    pub allocated_kwh: f64,
    pub kwh_estimated: f64,
    pub missing_secs: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub from: i64,
    pub to: i64,
    pub computed_at: i64,
    pub orders: Vec<OrderRow>,
    pub lines: Vec<LineRow>,
    pub meters: Vec<MeterRow>,
    pub warnings: Vec<String>,
}

/// Monotonic kWh points of one meter over `[from, to]`, thinned to one per
/// [`THIN_SECS`] but keeping the samples on both sides of every gap and every reset.
pub async fn read_meter(storage: &Storage, m: &WoMeter, from: i64, to: i64) -> Result<Vec<Point>> {
    let mut un = CounterUnwrapper::new(m.rollover);
    let mut out: Vec<Point> = Vec::new();
    let mut prev: Option<Point> = None;
    let mut s = from.div_euclid(3600) * 3600;
    while s <= to {
        let samples = storage
            .query_history(&m.device_id, &m.kwh_metric, s.max(from), (s + 3599).min(to))
            .await?;
        for d in samples {
            let Some(mut p) = un.push(d.timestamp, d.value) else {
                continue;
            };
            p.value *= m.multiplier;
            let keep = match (out.last(), prev) {
                (None, _) => true,
                (Some(k), Some(pv)) => {
                    p.ts - k.ts >= THIN_SECS || p.reset || p.ts - pv.ts > m.max_gap_secs
                }
                (Some(_), None) => true,
            };
            if keep {
                if let (Some(pv), Some(k)) = (prev, out.last())
                    && pv.ts != k.ts
                    && p.ts - pv.ts > m.max_gap_secs
                {
                    out.push(pv);
                }
                out.push(p);
            }
            prev = Some(p);
        }
        s += 3600;
    }
    if let (Some(pv), Some(k)) = (prev, out.last())
        && pv.ts != k.ts
    {
        out.push(pv);
    }
    // Keep the series strictly increasing in time.
    out.dedup_by_key(|p| p.ts);
    Ok(out)
}

/// Compute the report for orders that ran in `[from, to)`, optionally one line.
pub async fn compute(
    storage: &Storage,
    from: i64,
    to: i64,
    line_filter: Option<i64>,
    now: i64,
) -> Result<Report> {
    let (lines, meters, tariffs, orders, baselines) = storage
        .with_conn(move |c| {
            Ok((
                store::list_lines(c)?,
                store::list_meters(c)?,
                store::list_tariffs(c)?,
                store::orders_in(c, from, to, None)?,
                store::baselines(c)?,
            ))
        })
        .await?;
    build(
        storage,
        &lines,
        &meters,
        &tariffs,
        orders,
        &baselines,
        from,
        to,
        line_filter,
        now,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn build(
    storage: &Storage,
    lines: &[WoLine],
    meters: &[WoMeter],
    tariffs: &[TouTariff],
    orders: Vec<WoOrder>,
    baselines: &HashMap<String, f64>,
    from: i64,
    to: i64,
    line_filter: Option<i64>,
    now: i64,
) -> Result<Report> {
    let mut warnings = Vec::new();
    // Every line sharing a meter with a selected line takes part, so shared
    // meters are split the same way whichever line is asked for.
    let mut wanted: Vec<i64> = match line_filter {
        Some(l) => vec![l],
        None => lines.iter().map(|l| l.id).collect(),
    };
    loop {
        let before = wanted.len();
        let mids: Vec<i64> = lines
            .iter()
            .filter(|l| wanted.contains(&l.id))
            .flat_map(|l| l.meters.iter().map(|m| m.meter_id))
            .collect();
        for l in lines {
            if !wanted.contains(&l.id) && l.meters.iter().any(|m| mids.contains(&m.meter_id)) {
                wanted.push(l.id);
            }
        }
        if wanted.len() == before {
            break;
        }
    }
    let lines: Vec<&WoLine> = lines.iter().filter(|l| wanted.contains(&l.id)).collect();
    let orders: Vec<WoOrder> = orders
        .into_iter()
        .filter(|o| wanted.contains(&o.line_id))
        .collect();

    // The computed range covers every selected order whole.
    let mut lo = from;
    let mut hi = to;
    let inputs: Vec<OrderInput> = orders
        .iter()
        .map(|o| {
            let segments = o.folded().segments_until(now.min(hi.max(now)));
            OrderInput {
                order_id: o.id,
                line_id: o.line_id,
                segments,
                qty_good: o.qty_good,
                qty_reject: o.qty_reject,
            }
        })
        .collect();
    for i in &inputs {
        if let (Some(f), Some(l)) = (i.segments.first(), i.segments.last()) {
            lo = lo.min(f.0);
            hi = hi.max(l.1);
        }
    }
    hi = hi.min(now.max(from + 1));
    if hi - lo > MAX_RANGE_SECS + 7 * 86_400 {
        anyhow::bail!(
            "the orders in this range span more than 38 days; pick a shorter range or line"
        );
    }

    // Meters of the selected lines.
    let mut series = Vec::new();
    let mut meter_rows = Vec::new();
    for m in meters {
        let feeds: Vec<(i64, f64)> = lines
            .iter()
            .filter_map(|l| {
                l.meters
                    .iter()
                    .find(|r| r.meter_id == m.id)
                    .map(|r| (l.id, r.weight))
            })
            .collect();
        if feeds.is_empty() {
            continue;
        }
        if feeds.len() > 1 {
            let rules: Vec<_> = feeds
                .iter()
                .filter_map(|(lid, _)| lines.iter().find(|l| l.id == *lid).map(|l| l.rule))
                .collect();
            if rules.windows(2).any(|w| w[0] != w[1]) {
                warnings.push(format!(
                    "Meter '{}' feeds lines with different split rules; the first line's rule ({}) is used.",
                    m.name,
                    rules[0].as_str()
                ));
            }
        }
        let pts = read_meter(
            storage,
            m,
            lo - EDGE_SECS.max(m.max_gap_secs),
            hi + EDGE_SECS,
        )
        .await?;
        series.push(MeterSeries {
            meter_id: m.id,
            points: pts,
            max_gap_secs: m.max_gap_secs,
            lines: feeds,
        });
        meter_rows.push(m);
    }
    let tariff_of: HashMap<i64, &TouTariff> = lines
        .iter()
        .filter_map(|l| {
            l.tariff_id
                .and_then(|t| tariffs.iter().find(|x| x.id == t))
                .map(|t| (l.id, t))
        })
        .collect();
    let params = Params {
        from: lo,
        to: hi,
        tariffs: tariff_of.clone(),
        demand_secs: lines.first().map(|l| l.demand_secs).unwrap_or(900),
    };
    let lp: Vec<LineParams> = lines
        .iter()
        .map(|l| LineParams {
            line_id: l.id,
            rule: l.rule,
            changeover_max_secs: l.changeover_max_secs,
        })
        .collect();
    let a = alloc::allocate(&series, &inputs, &lp, &params);

    let line_of = |id: i64| lines.iter().find(|l| l.id == id).copied();
    let mut rows: Vec<OrderRow> = orders
        .iter()
        .zip(&a.orders)
        .filter(|(o, _)| line_filter.is_none_or(|l| o.line_id == l))
        .map(|(o, e)| {
            let line = line_of(o.line_id);
            let tariff = tariff_of.get(&o.line_id);
            let has_meter = series
                .iter()
                .any(|s| s.lines.iter().any(|l| l.0 == o.line_id));
            let mut flags = Vec::new();
            if !has_meter {
                flags.push("no_meter");
            }
            if e.missing_secs > 0 {
                flags.push("meter_data_missing");
            }
            if e.gap_secs > 0 {
                flags.push("meter_gap");
            }
            if e.resets > 0 {
                flags.push("meter_reset");
            }
            if o.qty_good <= 0.0 {
                flags.push("no_good_units");
            }
            if o.running {
                flags.push("running");
            }
            let quality = if !has_meter || e.missing_secs > 0 {
                "incomplete"
            } else if e.gap_secs > 0 || e.resets > 0 {
                "estimated"
            } else {
                "ok"
            };
            OrderRow {
                id: o.id,
                ext_id: o.ext_id.clone(),
                line_id: o.line_id,
                line: line.map(|l| l.name.clone()).unwrap_or_default(),
                product: o.product.clone(),
                source: o.source.clone(),
                start: o.start,
                end: if o.running { None } else { o.end },
                running: o.running,
                runtime_secs: e.runtime_secs,
                qty_good: o.qty_good,
                qty_reject: o.qty_reject,
                unit: line
                    .map(|l| l.unit.clone())
                    .unwrap_or_else(|| "unit".into()),
                kwh: e.kwh,
                kwh_per_good_unit: (o.qty_good > 0.0).then(|| e.kwh / o.qty_good),
                peak_kw: e.peak_kw,
                cost: tariff.map(|_| e.cost.unwrap_or(0.0)),
                currency: tariff.map(|t| t.currency.clone()),
                bands: e.bands.clone(),
                co2_kg: line.and_then(|l| l.co2_kg_per_kwh).map(|f| f * e.kwh),
                paused_kwh: e.paused_kwh,
                changeover_kwh: e.changeover_kwh,
                changeover_cost: tariff.map(|_| e.changeover_cost.unwrap_or(0.0)),
                baseline_kwh_per_unit: None,
                baseline_source: None,
                vs_baseline_pct: None,
                quality,
                flags,
                kwh_estimated: e.kwh_estimated,
                gap_secs: e.gap_secs,
                missing_secs: e.missing_secs,
            }
        })
        .collect();

    // Baselines: configured per product, else the best clean finished order.
    let mut best: HashMap<String, f64> = HashMap::new();
    for r in &rows {
        if r.quality == "ok"
            && !r.running
            && !r.product.is_empty()
            && let Some(k) = r.kwh_per_good_unit
        {
            let b = best.entry(r.product.clone()).or_insert(k);
            *b = b.min(k);
        }
    }
    for r in &mut rows {
        let (b, src) = match baselines.get(&r.product) {
            Some(b) => (Some(*b), Some("configured")),
            None => match best.get(&r.product) {
                Some(b) => (Some(*b), Some("best_order")),
                None => (None, None),
            },
        };
        r.baseline_kwh_per_unit = b;
        r.baseline_source = src;
        r.vs_baseline_pct = match (r.kwh_per_good_unit, b) {
            (Some(k), Some(b)) if b > 0.0 => Some((k / b - 1.0) * 100.0),
            _ => None,
        };
    }

    let line_rows = lines
        .iter()
        .filter(|l| line_filter.is_none_or(|f| l.id == f))
        .map(|l| {
            let e = a
                .lines
                .iter()
                .find(|x| x.line_id == l.id)
                .cloned()
                .unwrap_or_default();
            let mine: Vec<&OrderRow> = rows.iter().filter(|r| r.line_id == l.id).collect();
            let good: f64 = mine.iter().map(|r| r.qty_good).sum();
            let tariff = tariff_of.get(&l.id);
            let total = e.order_kwh + e.paused_kwh + e.changeover_kwh + e.idle_kwh;
            LineRow {
                id: l.id,
                name: l.name.clone(),
                unit: l.unit.clone(),
                currency: tariff.map(|t| t.currency.clone()),
                order_kwh: e.order_kwh,
                paused_kwh: e.paused_kwh,
                changeover_kwh: e.changeover_kwh,
                changeover_cost: tariff.map(|_| e.changeover_cost.unwrap_or(0.0)),
                idle_kwh: e.idle_kwh,
                idle_cost: tariff.map(|_| e.idle_cost.unwrap_or(0.0)),
                co2_kg: l.co2_kg_per_kwh.map(|f| f * total),
                orders: mine.len(),
                qty_good: good,
                kwh_per_good_unit: (good > 0.0).then(|| e.order_kwh / good),
            }
        })
        .collect();
    let meters_out = meter_rows
        .iter()
        .zip(&a.meters)
        .map(|(m, c)| MeterRow {
            id: m.id,
            name: m.name.clone(),
            metered_kwh: c.metered_kwh,
            allocated_kwh: c.allocated_kwh,
            kwh_estimated: c.kwh_estimated,
            missing_secs: c.missing_secs,
        })
        .collect();
    if lo < from || hi > to {
        warnings.push(
            "Orders that started before or ended after the range are included whole; idle energy covers the same widened span."
                .into(),
        );
    }
    Ok(Report {
        from,
        to,
        computed_at: now,
        orders: rows,
        lines: line_rows,
        meters: meters_out,
        warnings,
    })
}

// ── CSV ──

fn csv_field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@']) && s.parse::<f64>().is_err() {
        format!("'{s}")
    } else {
        s.to_string()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn num(v: Option<f64>, dp: usize) -> String {
    v.map(|v| format!("{v:.dp$}")).unwrap_or_default()
}

pub fn iso(ts: Option<i64>) -> String {
    ts.and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
        .and_then(|t| {
            t.format(&time::format_description::well_known::Rfc3339)
                .ok()
        })
        .unwrap_or_default()
}

pub const CSV_HEADER: &str = "order_id,line,product,source,start,end,running,runtime_h,qty_good,qty_reject,unit,kwh,kwh_per_good_unit,peak_kw,cost,currency,co2_kg,paused_kwh,changeover_kwh,baseline_kwh_per_unit,baseline_source,vs_baseline_pct,quality,flags,kwh_estimated,gap_min,missing_min,bands";

pub fn to_csv(r: &Report) -> String {
    let mut out = String::from("\u{feff}");
    out.push_str(CSV_HEADER);
    out.push_str("\r\n");
    for o in &r.orders {
        let bands = o
            .bands
            .iter()
            .map(|(k, v)| format!("{k}={:.3}kWh/{:.2}", v.kwh, v.cost))
            .collect::<Vec<_>>()
            .join(" ");
        let fields = [
            csv_field(&o.ext_id),
            csv_field(&o.line),
            csv_field(&o.product),
            o.source.clone(),
            iso(o.start),
            iso(o.end),
            o.running.to_string(),
            format!("{:.3}", o.runtime_secs as f64 / 3600.0),
            format!("{}", o.qty_good),
            format!("{}", o.qty_reject),
            csv_field(&o.unit),
            format!("{:.3}", o.kwh),
            num(o.kwh_per_good_unit, 6),
            num(o.peak_kw, 2),
            num(o.cost, 2),
            o.currency.clone().unwrap_or_default(),
            num(o.co2_kg, 2),
            format!("{:.3}", o.paused_kwh),
            format!("{:.3}", o.changeover_kwh),
            num(o.baseline_kwh_per_unit, 6),
            o.baseline_source.unwrap_or("").to_string(),
            num(o.vs_baseline_pct, 1),
            o.quality.to_string(),
            o.flags.join(" "),
            format!("{:.3}", o.kwh_estimated),
            format!("{:.1}", o.gap_secs as f64 / 60.0),
            format!("{:.1}", o.missing_secs as f64 / 60.0),
            csv_field(&bands),
        ];
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    out
}
