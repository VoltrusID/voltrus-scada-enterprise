//! End to end on an in-memory core database: synthetic meter samples in the
//! historian, orders from events, then the per-order report.

use voltrus::storage::Storage;

use super::alloc::Rule;
use super::ingest::{EventKind, OrderEvent, Source};
use super::report::{self, Report};
use super::store::{self, LineMeterRef, WoLine, WoMeter};
use super::tou::TouTariff;
use super::{demo, mes};

const H: i64 = 3600;
// 2026-11-02 00:00 WIB (Monday).
const DAY: i64 = 1_793_552_400;

async fn db() -> Storage {
    let s = Storage::new_in_memory().unwrap();
    s.with_conn(|c| Ok(crate::energy::ensure_schema(c)?))
        .await
        .unwrap();
    s
}

/// One sample a minute of a counter rising `kw` kWh per hour over `[from, to]`,
/// skipping samples inside `skip`.
async fn samples(s: &Storage, metric: &str, from: i64, to: i64, kw: f64, skip: Option<(i64, i64)>) {
    let mut rows = Vec::new();
    let mut t = from;
    while t <= to {
        if !skip.is_some_and(|(a, b)| t > a && t < b) {
            rows.push((
                "meters".to_string(),
                t,
                metric.to_string(),
                1000.0 + kw * (t - from) as f64 / 3600.0,
            ));
        }
        t += 60;
    }
    s.insert_batch(&rows).await.unwrap();
}

async fn meter(s: &Storage, metric: &str) -> i64 {
    let m = WoMeter {
        id: 0,
        name: metric.into(),
        device_id: "meters".into(),
        kwh_metric: metric.into(),
        multiplier: 1.0,
        rollover: None,
        max_gap_secs: 300,
    };
    s.with_conn(move |c| store::save_meter(c, &m, 0))
        .await
        .unwrap()
}

async fn line(
    s: &Storage,
    name: &str,
    meters: Vec<(i64, f64)>,
    rule: Rule,
    tariff: Option<i64>,
) -> i64 {
    let l = WoLine {
        id: 0,
        name: name.into(),
        codes: vec![name.to_lowercase()],
        tariff_id: tariff,
        rule,
        changeover_max_secs: 3600,
        demand_secs: 900,
        co2_kg_per_kwh: Some(0.8),
        unit: "bottle".into(),
        plc: None,
        meters: meters
            .into_iter()
            .map(|(meter_id, weight)| LineMeterRef { meter_id, weight })
            .collect(),
    };
    s.with_conn(move |c| store::save_line(c, &l, 0))
        .await
        .unwrap()
}

async fn order(
    s: &Storage,
    line_id: i64,
    ext: &str,
    product: &str,
    start: i64,
    end: i64,
    good: f64,
    reject: f64,
) -> i64 {
    let ext = ext.to_string();
    let product = product.to_string();
    s.with_conn(move |c| {
        let mk = |kind, ts, g, r| OrderEvent {
            kind,
            ts,
            station: String::new(),
            op_seq: None,
            qty_good: g,
            qty_reject: r,
        };
        store::ingest(
            c,
            line_id,
            &ext,
            Some(&product),
            Source::Api,
            "a",
            &mk(EventKind::Start, start, 0.0, 0.0),
            0,
        )?;
        Ok(store::ingest(
            c,
            line_id,
            &ext,
            None,
            Source::Api,
            "b",
            &mk(EventKind::End, end, good, reject),
            0,
        )?
        .order_id)
    })
    .await
    .unwrap()
}

async fn run(s: &Storage, from: i64, to: i64) -> Report {
    report::compute(s, from, to, None, to + 86_400)
        .await
        .unwrap()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6 * b.abs().max(1.0)
}

fn by<'a>(r: &'a Report, ext: &str) -> &'a report::OrderRow {
    r.orders.iter().find(|o| o.ext_id == ext).unwrap()
}

fn conserved(r: &Report) {
    for m in &r.meters {
        assert!(close(m.metered_kwh, m.allocated_kwh), "{m:?}");
    }
}

#[tokio::test]
async fn an_order_across_the_peak_boundary_is_priced_band_by_band() {
    let s = db().await;
    let tid = s
        .with_conn(|c| store::save_tariff(c, &TouTariff::pln_i3(), 0))
        .await
        .unwrap();
    let m = meter(&s, "kwh").await;
    let l = line(&s, "L1", vec![(m, 1.0)], Rule::Runtime, Some(tid)).await;
    samples(&s, "kwh", DAY + 16 * H, DAY + 21 * H, 120.0, None).await;
    // 17:00 to 19:30 WIB: one hour LWBP, 1.5 hours WBP (18:00-22:00).
    order(
        &s,
        l,
        "WO-1",
        "Water",
        DAY + 17 * H,
        DAY + 19 * H + 1800,
        10_000.0,
        50.0,
    )
    .await;
    let r = run(&s, DAY + 16 * H, DAY + 21 * H).await;
    let o = by(&r, "WO-1");
    assert!(close(o.kwh, 300.0), "{o:?}");
    assert!(close(o.bands["LWBP"].kwh, 120.0));
    assert!(close(o.bands["WBP"].kwh, 180.0));
    let expect = 120.0 * 1035.78 + 180.0 * 1035.78 * 1.4;
    assert!(close(o.cost.unwrap(), expect), "{:?} vs {expect}", o.cost);
    assert_eq!(o.currency.as_deref(), Some("IDR"));
    assert!(close(o.kwh_per_good_unit.unwrap(), 0.03));
    assert!(close(o.peak_kw.unwrap(), 120.0));
    assert!(close(o.co2_kg.unwrap(), 240.0));
    assert_eq!(o.quality, "ok");
    // The hour before and the 1.5 h after are idle, not hidden.
    let li = &r.lines[0];
    assert!(close(li.idle_kwh, 120.0 + 180.0), "{li:?}");
    conserved(&r);
}

#[tokio::test]
async fn overlapping_orders_on_a_shared_meter_follow_the_split_rule() {
    for (rule, a_kwh, b_kwh) in [
        (Rule::Runtime, 90.0, 90.0),
        // A makes 500/h, B 1500/h: the overlapping hour splits 1:3.
        (Rule::Quantity, 75.0, 105.0),
        // Fixed 1:3 shares whether a line runs or not.
        (Rule::Fixed, 30.0, 90.0),
    ] {
        let s = db().await;
        let m = meter(&s, "shared").await;
        let a = line(&s, "A", vec![(m, 1.0)], rule, None).await;
        let b = line(&s, "B", vec![(m, 3.0)], rule, None).await;
        samples(&s, "shared", DAY + 7 * H, DAY + 12 * H, 60.0, None).await;
        order(&s, a, "WO-A", "X", DAY + 8 * H, DAY + 10 * H, 1000.0, 0.0).await;
        order(&s, b, "WO-B", "Y", DAY + 9 * H, DAY + 11 * H, 3000.0, 0.0).await;
        let r = run(&s, DAY + 8 * H, DAY + 11 * H).await;
        assert!(
            close(by(&r, "WO-A").kwh, a_kwh),
            "{rule:?}: {:?}",
            by(&r, "WO-A")
        );
        assert!(
            close(by(&r, "WO-B").kwh, b_kwh),
            "{rule:?}: {:?}",
            by(&r, "WO-B")
        );
        conserved(&r);
        let total: f64 = r
            .lines
            .iter()
            .map(|l| l.order_kwh + l.idle_kwh + l.changeover_kwh + l.paused_kwh)
            .sum();
        assert!(close(total, r.meters[0].metered_kwh), "{rule:?}");
        // Asking for one line still splits the shared meter the same way.
        let one = report::compute(&s, DAY + 8 * H, DAY + 11 * H, Some(a), DAY + 2 * 86_400)
            .await
            .unwrap();
        assert_eq!(one.orders.len(), 1);
        assert!(close(one.orders[0].kwh, a_kwh));
    }
}

#[tokio::test]
async fn a_multi_meter_line_adds_its_meters() {
    let s = db().await;
    let m1 = meter(&s, "filler").await;
    let m2 = meter(&s, "blower").await;
    let l = line(&s, "L1", vec![(m1, 1.0), (m2, 1.0)], Rule::Runtime, None).await;
    samples(&s, "filler", DAY, DAY + 3 * H, 50.0, None).await;
    samples(&s, "blower", DAY, DAY + 3 * H, 150.0, None).await;
    order(&s, l, "WO-1", "X", DAY + H, DAY + 2 * H, 100.0, 0.0).await;
    let r = run(&s, DAY, DAY + 3 * H).await;
    assert!(close(by(&r, "WO-1").kwh, 200.0));
    assert!(close(by(&r, "WO-1").peak_kw.unwrap(), 200.0));
}

#[tokio::test]
async fn a_meter_gap_is_flagged_not_silently_filled() {
    let s = db().await;
    let m = meter(&s, "kwh").await;
    let l = line(&s, "L1", vec![(m, 1.0)], Rule::Runtime, None).await;
    // No samples from 09:00 to 09:40; data ends at 12:30.
    samples(
        &s,
        "kwh",
        DAY + 7 * H,
        DAY + 12 * H + 1800,
        60.0,
        Some((DAY + 9 * H, DAY + 9 * H + 2400)),
    )
    .await;
    order(&s, l, "WO-GAP", "X", DAY + 8 * H, DAY + 10 * H, 100.0, 0.0).await;
    order(&s, l, "WO-END", "X", DAY + 12 * H, DAY + 13 * H, 100.0, 0.0).await;
    order(
        &s,
        l,
        "WO-OK",
        "X",
        DAY + 10 * H + 600,
        DAY + 11 * H + 600,
        100.0,
        0.0,
    )
    .await;
    let r = run(&s, DAY + 8 * H, DAY + 13 * H).await;
    let g = by(&r, "WO-GAP");
    assert_eq!(g.quality, "estimated");
    assert!(g.flags.contains(&"meter_gap"));
    assert_eq!(g.gap_secs, 2400);
    assert!(close(g.kwh_estimated, 40.0), "{g:?}");
    // Energy across the gap is conserved (the counter difference), not lost.
    assert!(close(g.kwh, 120.0));
    let e = by(&r, "WO-END");
    assert_eq!(e.quality, "incomplete");
    assert!(e.flags.contains(&"meter_data_missing"));
    assert_eq!(e.missing_secs, 1800);
    assert!(close(e.kwh, 30.0));
    assert_eq!(by(&r, "WO-OK").quality, "ok");
    // Only the clean order sets the product's best-order baseline.
    assert_eq!(by(&r, "WO-GAP").baseline_source, Some("best_order"));
    assert!(close(by(&r, "WO-GAP").baseline_kwh_per_unit.unwrap(), 0.6));
    conserved(&r);
}

#[tokio::test]
async fn an_order_with_zero_good_units_has_no_kwh_per_unit() {
    let s = db().await;
    let m = meter(&s, "kwh").await;
    let l = line(&s, "L1", vec![(m, 1.0)], Rule::Runtime, None).await;
    samples(&s, "kwh", DAY, DAY + 4 * H, 100.0, None).await;
    order(&s, l, "WO-QA", "Juice", DAY + H, DAY + 2 * H, 0.0, 800.0).await;
    order(
        &s,
        l,
        "WO-OK",
        "Juice",
        DAY + 2 * H + 1200,
        DAY + 3 * H + 1200,
        1000.0,
        5.0,
    )
    .await;
    let r = run(&s, DAY, DAY + 4 * H).await;
    let z = by(&r, "WO-QA");
    assert!(close(z.kwh, 100.0));
    assert_eq!(z.kwh_per_good_unit, None);
    assert_eq!(z.vs_baseline_pct, None);
    assert!(z.flags.contains(&"no_good_units"));
    let ok = by(&r, "WO-OK");
    assert!(close(ok.kwh_per_good_unit.unwrap(), 0.1));
    assert_eq!(ok.baseline_source, Some("best_order"));
    assert!(close(ok.vs_baseline_pct.unwrap(), 0.0));
    // The 20 minutes between the orders are changeover, credited to WO-OK
    // but not added to its kWh.
    assert!(close(ok.changeover_kwh, 100.0 / 3.0), "{ok:?}");
    // CSV and PDF render.
    let csv = report::to_csv(&r);
    assert!(csv.contains("WO-QA") && csv.contains("no_good_units"));
    let pdf = super::pdf::render(&r, "Test", 7 * H, "Asia/Jakarta");
    assert!(pdf.starts_with(b"%PDF"));
}

#[tokio::test]
async fn pauses_are_reported_apart_and_a_configured_baseline_wins() {
    let s = db().await;
    let m = meter(&s, "kwh").await;
    let l = line(&s, "L1", vec![(m, 1.0)], Rule::Runtime, None).await;
    samples(&s, "kwh", DAY, DAY + 4 * H, 60.0, None).await;
    s.with_conn(move |c| {
        let mk = |kind, ts| OrderEvent {
            kind,
            ts,
            station: String::new(),
            op_seq: None,
            qty_good: 0.0,
            qty_reject: 0.0,
        };
        for (k, t, key) in [
            (EventKind::Start, DAY + H, "1"),
            (EventKind::Pause, DAY + 2 * H, "2"),
            (EventKind::Resume, DAY + 2 * H + 1800, "3"),
            (EventKind::End, DAY + 3 * H, "4"),
        ] {
            store::ingest(c, l, "WO-P", Some("Tea"), Source::Hmi, key, &mk(k, t), 0)?;
        }
        store::ingest(
            c,
            l,
            "WO-P",
            None,
            Source::Hmi,
            "5",
            &OrderEvent {
                qty_good: 600.0,
                ..mk(EventKind::Qty, DAY + 3 * H)
            },
            0,
        )?;
        store::set_baseline(c, "Tea", Some(0.2))
    })
    .await
    .unwrap();
    let r = run(&s, DAY, DAY + 4 * H).await;
    let o = by(&r, "WO-P");
    assert_eq!(o.runtime_secs, 5400);
    assert!(close(o.kwh, 90.0));
    assert!(close(o.paused_kwh, 30.0));
    assert_eq!(o.baseline_source, Some("configured"));
    assert!(close(o.vs_baseline_pct.unwrap(), -25.0));
}

#[tokio::test]
async fn mes_events_build_orders_and_retries_change_nothing() {
    let s = db().await;
    let m = meter(&s, "kwh").await;
    let l = line(&s, "Bottling", vec![(m, 1.0)], Rule::Runtime, None).await;
    s.with_conn(move |c| {
        let mut li = store::get_line(c, l)?.unwrap();
        li.codes = vec!["L2".into()];
        store::save_line(c, &li, 0)?;
        Ok(())
    })
    .await
    .unwrap();
    let ev = |id: &str, event: &str, at: &str, g: f64| -> mes::ProductionEvent {
        serde_json::from_value(serde_json::json!({
            "eventId": id, "event": event, "occurredAt": at, "workOrderId": "w", "woCode": "WO-9",
            "partCode": "P", "partName": "Water", "operationSeq": 10, "stationCode": "FIL",
            "stationName": "Filler", "lineCode": "L2", "qtyGood": g, "qtyScrap": 1, "qtyRework": 0
        }))
        .unwrap()
    };
    let events = [
        ev("e1", "started", "2026-11-02T01:00:00Z", 0.0),
        ev("e2", "qty_reported", "2026-11-02T02:00:00Z", 400.0),
        ev("e3", "completed", "2026-11-02T03:00:00Z", 600.0),
        ev("e2", "qty_reported", "2026-11-02T02:00:00Z", 400.0),
    ];
    let res = s
        .with_conn(move |c| {
            let mut out = Vec::new();
            for e in &events {
                let mp = mes::map(e).unwrap();
                let line = store::line_by_code(c, &mp.line_codes[0])?.unwrap();
                out.push(store::ingest(
                    c,
                    line.id,
                    &mp.ext_id,
                    Some(&mp.product),
                    Source::VoltrusMes,
                    &mp.key,
                    &mp.event,
                    0,
                )?);
            }
            Ok(out)
        })
        .await
        .unwrap();
    assert!(!res[3].stored);
    let o = s
        .with_conn(move |c| store::get_order(c, res[0].order_id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(o.segments, vec![(1_793_581_200, 1_793_588_400)]);
    // Every event carried one scrap unit; the retried e2 is not counted twice.
    assert_eq!((o.qty_good, o.qty_reject), (1000.0, 3.0));
    assert_eq!(o.product, "Water");
}

#[tokio::test]
async fn the_demo_plant_loads_and_reports() {
    let s = db().await;
    let now = DAY + 8 * 86_400 + 15 * H;
    demo::load(&s, now).await.unwrap();
    // Loading again adds nothing new.
    demo::load(&s, now).await.unwrap();
    let r = report::compute(&s, now - 7 * 86_400, now, None, now)
        .await
        .unwrap();
    assert!(r.orders.len() > 20, "{}", r.orders.len());
    assert!(r.orders.iter().any(|o| o.running));
    let gap: Vec<_> = r
        .orders
        .iter()
        .filter(|o| o.flags.contains(&"meter_gap"))
        .collect();
    assert_eq!(gap.len(), 1, "one order a week has the meter gap");
    assert!(gap[0].ext_id.ends_with("-B1") && gap[0].gap_secs >= 24 * 60);
    assert!(r.orders.iter().any(|o| o.flags.contains(&"no_good_units")));
    assert!(r.orders.iter().any(|o| o.bands.contains_key("WBP")));
    assert!(
        r.lines
            .iter()
            .all(|l| l.idle_kwh > 0.0 && l.changeover_kwh > 0.0)
    );
    conserved(&r);
    if let Ok(path) = std::env::var("EMS_PDF_OUT") {
        std::fs::write(path, super::pdf::render(&r, "Demo", 7 * H, "Asia/Jakarta")).unwrap();
    }
    // The ticker continues from where it stopped.
    assert!(demo::extend(&s, now + 600).await.unwrap() > 0);
}
