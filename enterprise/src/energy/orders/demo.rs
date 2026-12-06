//! A demo dataset: an invented bottling plant with two lines, three meters
//! (one shared) and a week of minute samples and work orders, extended every
//! minute while the demo is on so the live demo always has a running order.
//!
//! Everything is deterministic in absolute time: loading it twice or extending
//! it writes the same orders and the same samples.

use std::time::Duration;

use anyhow::Result;
use voltrus::storage::Storage;

use super::alloc::Rule;
use super::ingest::{EventKind, OrderEvent, Source};
use super::store::{self, LineMeterRef, WoLine, WoMeter};
use super::tou::TouTariff;

pub const DEVICE: &str = "demo-energy-meters";
const KEY_ACTIVE: &str = "demo_active";
const KEY_UNTIL: &str = "demo_until";
const KEY_COUNTERS: &str = "demo_counters";
const KEY_LINES: &str = "demo_lines";
const WIB: i64 = 7 * 3600;
const STEP: i64 = 60;

struct Product {
    name: &'static str,
    kw: f64,
    per_hour: f64,
}

const L3_PRODUCTS: [Product; 3] = [
    Product {
        name: "Still water 600 ml",
        kw: 182.0,
        per_hour: 12_000.0,
    },
    Product {
        name: "Sparkling water 330 ml",
        kw: 214.0,
        per_hour: 15_000.0,
    },
    Product {
        name: "Iced tea 500 ml (hot fill)",
        kw: 246.0,
        per_hour: 9_000.0,
    },
];
const L4_PRODUCTS: [Product; 2] = [
    Product {
        name: "Case 24 x 600 ml",
        kw: 38.0,
        per_hour: 480.0,
    },
    Product {
        name: "Case 24 x 330 ml",
        kw: 34.0,
        per_hour: 600.0,
    },
];

/// Deterministic pseudo-random in [0, 1).
fn rnd(a: i64, b: i64) -> f64 {
    let mut x = (a as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (b as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 31;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 29;
    (x >> 11) as f64 / (1u64 << 53) as f64
}

#[derive(Debug, Clone)]
pub struct DemoOrder {
    pub line: usize,
    pub ext_id: String,
    pub product: usize,
    pub start: i64,
    pub end: i64,
    /// A 15-minute stop in the middle (minor stoppage), as a pause.
    pub pause: Option<(i64, i64)>,
    pub good: f64,
    pub reject: f64,
}

/// The orders of line `line` (0 = bottling, 1 = case packing) on the local
/// day starting at `day_start` (UTC instant of local midnight).
pub fn day_orders(line: usize, day_start: i64) -> Vec<DemoOrder> {
    let day = (day_start + WIB).div_euclid(86_400);
    // Sunday off.
    if (day + 3).rem_euclid(7) == 6 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut t = day_start + 6 * 3600 + if line == 1 { 1800 } else { 0 };
    let close = day_start + 22 * 3600;
    let mut n = 0;
    while t < close - 3600 {
        let r = rnd(day * 10 + line as i64, n);
        let dur = (150.0 + r * 150.0) as i64 * 60;
        let end = (t + dur).min(close);
        let products = if line == 0 {
            L3_PRODUCTS.len()
        } else {
            L4_PRODUCTS.len()
        };
        let product = ((day + n) as usize + line) % products;
        let per_hour = if line == 0 {
            L3_PRODUCTS[product].per_hour
        } else {
            L4_PRODUCTS[product].per_hour
        };
        let pause = (rnd(day, n + 100) < 0.35).then(|| {
            let ps = t + (end - t) / 2;
            (ps, ps + 15 * 60)
        });
        let run_h = (end - t - pause.map_or(0, |p| p.1 - p.0)) as f64 / 3600.0;
        let made = (per_hour * run_h * (0.86 + 0.1 * rnd(day, n + 200))).round();
        let reject_rate = 0.004 + 0.01 * rnd(day, n + 300);
        let mut reject = (made * reject_rate).round();
        let mut good = made - reject;
        // One batch a week fails QA: every unit rejected.
        if line == 1 && n == 1 && (day + 3).rem_euclid(7) == 3 {
            reject = made;
            good = 0.0;
        }
        let date = time::Date::from_julian_day((day + 2_440_588) as i32).unwrap_or(time::Date::MIN);
        out.push(DemoOrder {
            line,
            ext_id: format!(
                "WO-{}{:02}{:02}-{}{}",
                date.year() % 100,
                date.month() as u8,
                date.day(),
                if line == 0 { "B" } else { "P" },
                n + 1
            ),
            product,
            start: t,
            end,
            pause,
            good,
            reject,
        });
        let changeover = (20.0 + 25.0 * rnd(day, n + 400)) as i64 * 60;
        t = end + changeover;
        n += 1;
    }
    out
}

fn orders_between(from: i64, to: i64) -> Vec<DemoOrder> {
    let mut out = Vec::new();
    let first = (from + WIB).div_euclid(86_400) - 1;
    let last = (to + WIB).div_euclid(86_400);
    for d in first..=last {
        let start = d * 86_400 - WIB;
        for line in 0..2 {
            out.extend(day_orders(line, start));
        }
    }
    out
}

/// kW of the three meters at `t`: bottling line, case packer, shared compressed air.
fn power(orders: &[DemoOrder], t: i64) -> [f64; 3] {
    let state = |line: usize| -> (f64, bool) {
        for o in orders.iter().filter(|o| o.line == line) {
            if t >= o.start && t < o.end {
                if o.pause.is_some_and(|(a, b)| t >= a && t < b) {
                    return (if line == 0 { 70.0 } else { 9.0 }, false);
                }
                let kw = if line == 0 {
                    L3_PRODUCTS[o.product].kw
                } else {
                    L4_PRODUCTS[o.product].kw
                };
                return (kw, true);
            }
        }
        // Changeover (an order ended within the last hour) or idle.
        let recent = orders
            .iter()
            .any(|o| o.line == line && t >= o.end && t < o.end + 3600);
        let kw = match (line, recent) {
            (0, true) => 64.0,
            (0, false) => 21.0,
            (_, true) => 11.0,
            _ => 4.0,
        };
        (kw, false)
    };
    let (l3, r3) = state(0);
    let (l4, r4) = state(1);
    let air = 18.0 + if r3 { 52.0 } else { 0.0 } + if r4 { 14.0 } else { 0.0 };
    let n = |k: i64| 1.0 + 0.04 * (rnd(t / 60, k) - 0.5);
    [l3 * n(1), l4 * n(2), air * n(3)]
}

/// The meter-sample gaps of the demo: the bottling meter is silent for 25
/// minutes once a week (a "network outage"), 30 minutes into the first
/// bottling order of Wednesday, so an order shows the gap flag.
fn gaps(orders: &[DemoOrder]) -> Vec<(i64, i64)> {
    orders
        .iter()
        .filter(|o| o.line == 0 && o.ext_id.ends_with("-B1"))
        .filter(|o| ((o.start + WIB).div_euclid(86_400) + 3).rem_euclid(7) == 2)
        .map(|o| (o.start + 30 * 60, o.start + 55 * 60))
        .collect()
}

pub const METRICS: [&str; 3] = ["Line3_kWh", "Line4_kWh", "Air_kWh"];

/// Create the demo lines, meters and tariff (once) and write samples and
/// orders up to `now`. Returns the number of samples written.
pub async fn load(storage: &Storage, now: i64) -> Result<usize> {
    let existing = storage
        .with_conn(|c| store::get_config(c, KEY_LINES))
        .await?;
    if existing.is_none() {
        storage
            .with_conn(move |c| {
                let mut t = TouTariff::pln_i3();
                t.name = "PLN I-3 (demo)".into();
                let tid = store::save_tariff(c, &t, now)?;
                let mut ids = Vec::new();
                for (name, metric) in [
                    ("Bottling L3 main (demo)", METRICS[0]),
                    ("Case packer L4 (demo)", METRICS[1]),
                    ("Compressed air, shared L3/L4 (demo)", METRICS[2]),
                ] {
                    ids.push(store::save_meter(
                        c,
                        &WoMeter {
                            id: 0,
                            name: name.into(),
                            device_id: DEVICE.into(),
                            kwh_metric: metric.into(),
                            multiplier: 1.0,
                            rollover: None,
                            max_gap_secs: 300,
                        },
                        now,
                    )?);
                }
                let l3 = store::save_line(
                    c,
                    &WoLine {
                        id: 0,
                        name: "Line 3 PET bottling (demo)".into(),
                        codes: vec!["L3".into(), "BTL-3".into()],
                        tariff_id: Some(tid),
                        rule: Rule::Runtime,
                        changeover_max_secs: 3600,
                        demand_secs: 900,
                        co2_kg_per_kwh: Some(0.87),
                        unit: "bottle".into(),
                        plc: None,
                        meters: vec![
                            LineMeterRef {
                                meter_id: ids[0],
                                weight: 1.0,
                            },
                            LineMeterRef {
                                meter_id: ids[2],
                                weight: 1.0,
                            },
                        ],
                    },
                    now,
                )?;
                let l4 = store::save_line(
                    c,
                    &WoLine {
                        id: 0,
                        name: "Line 4 case packing (demo)".into(),
                        codes: vec!["L4".into(), "PCK-4".into()],
                        tariff_id: Some(tid),
                        rule: Rule::Runtime,
                        changeover_max_secs: 3600,
                        demand_secs: 900,
                        co2_kg_per_kwh: Some(0.87),
                        unit: "case".into(),
                        plc: None,
                        meters: vec![
                            LineMeterRef {
                                meter_id: ids[1],
                                weight: 1.0,
                            },
                            LineMeterRef {
                                meter_id: ids[2],
                                weight: 1.0,
                            },
                        ],
                    },
                    now,
                )?;
                store::set_config(c, KEY_LINES, Some(&format!("{l3},{l4}")))?;
                store::set_config(c, KEY_ACTIVE, Some("1"))?;
                Ok(())
            })
            .await?;
    } else {
        storage
            .with_conn(|c| store::set_config(c, KEY_ACTIVE, Some("1")))
            .await?;
    }
    extend(storage, now).await
}

/// Stop extending the demo (its data stays).
pub async fn stop(storage: &Storage) -> Result<()> {
    storage
        .with_conn(|c| store::set_config(c, KEY_ACTIVE, None))
        .await
}

pub async fn active(storage: &Storage) -> bool {
    storage
        .with_conn(|c| store::get_config(c, KEY_ACTIVE))
        .await
        .ok()
        .flatten()
        .is_some()
}

/// Write samples and order events from where the demo stopped to `now`.
pub async fn extend(storage: &Storage, now: i64) -> Result<usize> {
    let (until, counters, lines) = storage
        .with_conn(|c| {
            Ok((
                store::get_config(c, KEY_UNTIL)?,
                store::get_config(c, KEY_COUNTERS)?,
                store::get_config(c, KEY_LINES)?,
            ))
        })
        .await?;
    let Some(lines) = lines else { return Ok(0) };
    let line_ids: Vec<i64> = lines.split(',').filter_map(|s| s.parse().ok()).collect();
    if line_ids.len() != 2 {
        return Ok(0);
    }
    let now = now.div_euclid(STEP) * STEP;
    let from = until
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(now - 8 * 86_400)
        .max(now - 9 * 86_400);
    if from >= now {
        return Ok(0);
    }
    let mut cnt: [f64; 3] = counters
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or([125_000.0, 31_000.0, 58_000.0]);
    let orders = orders_between(from, now);
    let gap = gaps(&orders);
    let in_gap = |t: i64| gap.iter().any(|&(a, b)| t > a && t < b);
    let mut rows = Vec::new();
    let mut t = from;
    while t < now {
        let p = power(&orders, t);
        for i in 0..3 {
            cnt[i] += p[i] * STEP as f64 / 3600.0;
        }
        t += STEP;
        for i in 0..3 {
            if i == 0 && in_gap(t) {
                continue;
            }
            rows.push((
                DEVICE.to_string(),
                t,
                METRICS[i].to_string(),
                (cnt[i] * 1000.0).round() / 1000.0,
            ));
        }
        if rows.len() >= 3000 {
            storage.insert_batch(&rows).await?;
            rows.clear();
        }
    }
    storage.insert_batch(&rows).await?;
    let written = ((now - from) / STEP) as usize * 3;
    let counters = serde_json::to_string(&cnt)?;
    storage
        .with_conn(move |c| {
            for o in orders.iter().filter(|o| o.start < now) {
                let lid = line_ids[o.line];
                let product = if o.line == 0 {
                    L3_PRODUCTS[o.product].name
                } else {
                    L4_PRODUCTS[o.product].name
                };
                let mut evs = vec![(EventKind::Start, o.start, 0.0, 0.0)];
                if let Some((a, b)) = o.pause {
                    if a < now {
                        evs.push((EventKind::Pause, a, 0.0, 0.0));
                    }
                    if b < now {
                        evs.push((EventKind::Resume, b, 0.0, 0.0));
                    }
                }
                if o.end <= now {
                    evs.push((EventKind::End, o.end, o.good, o.reject));
                }
                for (k, ts, g, r) in evs {
                    let key = format!("demo:{}:{}", o.ext_id, k.as_str());
                    store::ingest(
                        c,
                        lid,
                        &o.ext_id,
                        Some(product),
                        Source::Demo,
                        &key,
                        &OrderEvent {
                            kind: k,
                            ts,
                            station: String::new(),
                            op_seq: None,
                            qty_good: g,
                            qty_reject: r,
                        },
                        now,
                    )?;
                }
            }
            store::set_config(c, KEY_UNTIL, Some(&now.to_string()))?;
            store::set_config(c, KEY_COUNTERS, Some(&counters))?;
            Ok(())
        })
        .await?;
    Ok(written)
}

/// Keep the demo current while it is on (active node only).
pub fn spawn() {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let Some(rt) = crate::try_rt() else { continue };
            if !voltrus::node_role::is_active() || !crate::energy::licensed(rt.tier()) {
                continue;
            }
            if active(&rt.storage).await
                && let Err(e) = extend(&rt.storage, voltrus::timeutil::now_secs()).await
            {
                tracing::warn!("Energy per order demo: {e:#}");
            }
        }
    });
}
