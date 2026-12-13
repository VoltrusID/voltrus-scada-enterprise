//! Batch reports: batch detection, step times, aggregation, and end to end on
//! an in-memory core database with synthetic history.

use voltrus::storage::Storage;

use super::defs::{self, Agg, Daily};
use super::handlers::{ReportQuery, range};
use super::report::{self, Window, aggregate, reduce, step_times, windows};

#[test]
fn batches_start_on_the_start_step_and_end_at_the_next_or_at_idle() {
    // 1 2 3 | 1 2 3 0 | 1 2 (running)
    let s = vec![
        (0, 3.0),
        (10, 1.0),
        (20, 2.0),
        (40, 3.0),
        (60, 1.0),
        (70, 2.0),
        (80, 3.0),
        (90, 0.0),
        (100, 1.0),
        (110, 2.0),
    ];
    assert_eq!(
        windows(&s, 1.0),
        vec![
            Window {
                start: 10,
                end: Some(60)
            },
            Window {
                start: 60,
                end: Some(90)
            },
            Window {
                start: 100,
                end: None
            },
        ]
    );
    // A history that starts inside step 1 has no known start for that batch.
    assert!(windows(&[(0, 1.0), (5, 2.0)], 1.0).is_empty());
    // Repeated samples of the start step are one start.
    assert_eq!(
        windows(&[(0, 2.0), (1, 1.0), (2, 1.0), (3, 2.0)], 1.0).len(),
        1
    );
}

#[test]
fn step_times_add_up_inside_the_window() {
    let s = vec![(0, 3.0), (10, 1.0), (20, 2.0), (40, 3.0), (60, 1.0)];
    assert_eq!(
        step_times(&s, 10, 60),
        vec![(1.0, 10), (2.0, 20), (3.0, 20)]
    );
    // Clipped at the window's edges.
    assert_eq!(step_times(&s, 15, 30), vec![(1.0, 5), (2.0, 10)]);
}

#[test]
fn aggregates_and_daily_reductions() {
    let s = vec![(0, 5.0), (1, 2.0), (2, f64::NAN), (3, 9.0)];
    assert_eq!(aggregate(&s, Agg::First), Some(5.0));
    assert_eq!(aggregate(&s, Agg::Last), Some(9.0));
    assert_eq!(aggregate(&s, Agg::Min), Some(2.0));
    assert_eq!(aggregate(&s, Agg::Max), Some(9.0));
    assert_eq!(aggregate(&s, Agg::Avg), Some(16.0 / 3.0));
    assert_eq!(aggregate(&s, Agg::Delta), Some(4.0));
    assert_eq!(aggregate(&[], Agg::Max), None);
    let v = [Some(1.0), None, Some(3.0)];
    assert_eq!(reduce(&v, Daily::Sum), Some(4.0));
    assert_eq!(reduce(&v, Daily::Avg), Some(2.0));
    assert_eq!(reduce(&v, Daily::Min), Some(1.0));
    assert_eq!(reduce(&v, Daily::Max), Some(3.0));
    assert_eq!(reduce(&[None], Daily::Sum), None);
}

#[test]
fn a_day_is_local_midnight_to_midnight() {
    let q = ReportQuery {
        date: Some("2026-12-13".into()),
        tz: Some("Asia/Jakarta".into()),
        ..Default::default()
    };
    let (from, to, offset, tz) = range(&q, 0).unwrap();
    // 2026-12-13 00:00 WIB = 2026-12-12 17:00 UTC.
    assert_eq!(from, 1_797_094_800);
    assert_eq!(to - from, 86_400);
    assert_eq!(offset, 7 * 3600);
    assert_eq!(tz, "Asia/Jakarta");
    let bad = ReportQuery {
        from: Some(10),
        to: Some(5),
        ..Default::default()
    };
    assert!(range(&bad, 0).is_err());
    let long = ReportQuery {
        from: Some(0),
        to: Some(40 * 86_400),
        ..Default::default()
    };
    assert!(range(&long, 0).is_err());
    let nonsense = ReportQuery {
        date: Some("13/12/2026".into()),
        ..Default::default()
    };
    assert!(range(&nonsense, 0).is_err());
}

async fn tag(s: &Storage, key: &str, unit: &str, decimals: i64, cfg: serde_json::Value) {
    s.create_data_source(
        key,
        key,
        unit,
        "#888888",
        0.0,
        100.0,
        0.0,
        0.0,
        0.0,
        0,
        decimals,
        "modbus",
        &cfg.to_string(),
        "frac",
        None,
        "sparkline",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_report_finds_batches_values_and_meters_in_the_history() {
    let s = Storage::new_in_memory().unwrap();
    let batch_def = serde_json::json!({"batch": {
    "unit": "CR-1", "kind": "crystalliser", "steps": ["Idle", "Fill", "Cool", "Filtration"],
    "start_step": 1, "number": "frac/cr1_batch",
    "values": [
        {"name": "Olein", "tag": "frac/cr1_olein", "agg": "max", "unit": "t", "daily": "sum"},
        {"name": "Yield", "tag": "frac/cr1_yield", "agg": "last", "daily": "avg"},
        {"name": "Missing", "tag": "frac/nope", "agg": "max"},
    ]}});
    tag(&s, "cr1_step", "", 0, batch_def).await;
    tag(&s, "cr1_batch", "", 0, serde_json::json!({})).await;
    tag(&s, "cr1_olein", "t", 1, serde_json::json!({})).await;
    tag(&s, "cr1_yield", "%", 1, serde_json::json!({})).await;
    tag(
        &s,
        "plant_kwh",
        "kWh",
        0,
        serde_json::json!({"report": {"daily": "delta", "label": "Plant electricity"}}),
    )
    .await;

    // Batches of 600 s: Fill 100, Cool 300, Filtration 200; every 10 s a sample.
    let t0: i64 = 1_800_000_000;
    let mut rows = Vec::new();
    for k in 0..(3 * 600 + 300) / 10 {
        let t = t0 + k * 10;
        let at = (t - t0) % 600;
        let n = (t - t0) / 600;
        let step = if at < 100 {
            1.0
        } else if at < 400 {
            2.0
        } else {
            3.0
        };
        let olein = if at < 400 {
            0.0
        } else {
            (at - 400) as f64 / 200.0 * (20.0 + n as f64)
        };
        for (m, v) in [
            ("cr1_step", step),
            ("cr1_batch", 100.0 + n as f64),
            ("cr1_olein", olein),
            ("cr1_yield", 70.0 + n as f64),
            ("plant_kwh", 5000.0 + (t - t0) as f64 / 10.0),
        ] {
            rows.push(("frac".to_string(), t, m.to_string(), v));
        }
    }
    // Something before the first batch, so its start is known.
    rows.push(("frac".to_string(), t0 - 10, "cr1_step".to_string(), 3.0));
    s.insert_batch(&rows).await.unwrap();

    let sources = s.list_data_sources(None).await.unwrap();
    let d = defs::read(&sources);
    assert_eq!(d.units.len(), 1);
    assert_eq!(d.meters.len(), 1);
    assert!(
        d.warnings.iter().any(|w| w.contains("frac/nope")),
        "{:?}",
        d.warnings
    );

    let now = t0 + 3 * 600 + 300;
    let r = report::compute(&s, &d, t0, now, now).await.unwrap();
    let u = &r.units[0];
    // Batches 100, 101 and 102 ended; 103 is running.
    assert_eq!(u.batches.len(), 3, "{u:?}");
    let b = &u.batches[1];
    assert_eq!(b.number, Some(101.0));
    assert_eq!(b.start, t0 + 600);
    assert_eq!(b.end, Some(t0 + 1200));
    assert_eq!(b.duration_secs, 600);
    let steps: Vec<(&str, i64)> = b.steps.iter().map(|s| (s.name.as_str(), s.secs)).collect();
    assert_eq!(
        steps,
        vec![("Fill", 100), ("Cool", 300), ("Filtration", 200)]
    );
    // The olein ramp's top is just under 21 t (the last sample before the end).
    let olein = b.values[0].value.unwrap();
    assert!(olein > 19.9 && olein <= 21.0, "{olein}");
    assert_eq!(b.values[1].value, Some(71.0));
    assert_eq!(b.values[2].value, None);
    assert_eq!(u.running.as_ref().unwrap().number, Some(103.0));
    assert_eq!(u.summary.batches, 3);
    assert_eq!(u.summary.avg_cycle_secs, Some(600.0));
    assert_eq!(u.summary.values[1].value, Some(71.0));
    let total_olein = r.kinds[0].values[0].value.unwrap();
    assert!(
        (total_olein
            - u.batches
                .iter()
                .map(|b| b.values[0].value.unwrap())
                .sum::<f64>())
        .abs()
            < 1e-9
    );
    assert_eq!(r.kinds[0].batches, 3);
    // The meter: 2100 s at 0.1 kWh/s.
    let m = &r.meters[0];
    assert_eq!(m.label, "Plant electricity");
    assert!((m.delta.unwrap() - 209.0).abs() < 1.0, "{m:?}");

    // CSV and PDF render.
    let csv = report::csv(&r, 7 * 3600);
    assert_eq!(csv.lines().count(), 4);
    assert!(csv.contains("Fill=1.7"));
    let pdf = super::pdf::render_report(&r, "Line 1", 7 * 3600, "Asia/Jakarta");
    assert!(pdf.starts_with(b"%PDF"));
    let rec = super::pdf::render_batch(u, b, "Line 1", 7 * 3600, "Asia/Jakarta");
    assert!(rec.starts_with(b"%PDF"));

    // A range that ends before the last batch ended reports what ended in it, no running batch.
    let r = report::compute(&s, &d, t0, t0 + 1300, now).await.unwrap();
    assert_eq!(r.units[0].batches.len(), 2);
    assert!(r.units[0].running.is_none());
}
