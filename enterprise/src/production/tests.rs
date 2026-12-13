//! Production reports: held history, integrals and averages, shifts and the
//! production day, and end to end on an in-memory core database.

use std::collections::HashMap;

use voltrus::storage::Storage;

use super::defs::{self, Agg, DerivedDef, Op};
use super::handlers::{DayQuery, day};
use super::report::{self, MAX_HOLD_SECS, compute, derive, segments, value_at};

#[test]
fn held_history_integrates_and_averages_over_time() {
    // 10 t/h for 30 min, then 20 t/h for 30 min, sampled every minute.
    let s: Vec<(i64, f64)> = (0..60)
        .map(|m| (m * 60, if m < 30 { 10.0 } else { 20.0 }))
        .collect();
    let i = compute(&s, 0, 3600, Agg::Integral, None).unwrap();
    assert!((i - 15.0).abs() < 1e-9, "{i}");
    assert_eq!(compute(&s, 0, 3600, Agg::Avg, None), Some(15.0));
    assert_eq!(compute(&s, 0, 3600, Agg::Max, None), Some(20.0));
    assert_eq!(compute(&s, 0, 3600, Agg::TimeAbove, Some(15.0)), Some(30.0));
    assert_eq!(compute(&s, 0, 3600, Agg::TimeBelow, Some(15.0)), Some(30.0));
    assert_eq!(
        compute(&s, 0, 3600, Agg::TimeAbove, None),
        None,
        "needs a limit"
    );
    // Sparse samples (deadband): time-weighted, not a plain mean of samples.
    let sparse = vec![
        (0, 0.0),
        (900, 0.0),
        (1800, 0.0),
        (2700, 0.0),
        (3000, 12.0),
        (3060, 12.0),
    ];
    assert_eq!(compute(&sparse, 0, 3600, Agg::Avg, None), Some(2.0));
    // The sample before the period stands at its start.
    assert_eq!(compute(&s, 1830, 1890, Agg::First, None), Some(20.0));
    assert_eq!(value_at(&s, 59 * 60 + 30), Some(20.0));
    // A meter: last minus first; none when it went back.
    let meter = vec![(0, 100.0), (600, 110.0), (1200, 125.0)];
    assert_eq!(compute(&meter, 0, 1800, Agg::Delta, None), Some(25.0));
    let reset = vec![(0, 100.0), (600, 3.0)];
    assert_eq!(compute(&reset, 0, 1200, Agg::Delta, None), None);
}

#[test]
fn rises_above_a_limit_are_counted() {
    // Off, on, off, on, on (one run), off: two starts; a start just before
    // the period does not count, one at its first sample does.
    let s: Vec<(i64, f64)> = [0.0, 1.0, 0.0, 1.0, 1.0, 0.0]
        .iter()
        .enumerate()
        .map(|(i, v)| (i as i64 * 60, *v))
        .collect();
    assert_eq!(compute(&s, 0, 360, Agg::CountAbove, Some(0.5)), Some(2.0));
    assert_eq!(compute(&s, 60, 360, Agg::CountAbove, Some(0.5)), Some(2.0));
    assert_eq!(compute(&s, 120, 360, Agg::CountAbove, Some(0.5)), Some(1.0));
    assert_eq!(
        compute(&s, 0, 360, Agg::CountAbove, None),
        None,
        "needs a limit"
    );
}

#[test]
fn an_outage_is_not_production() {
    // Samples stop for two hours: only MAX_HOLD_SECS of the last one count.
    let s = vec![(0, 10.0), (60, 10.0), (7260, 10.0), (7320, 10.0)];
    let segs = segments(&s, 0, 7380);
    let covered: i64 = segs.iter().map(|g| g.1 - g.0).sum();
    assert_eq!(covered, 60 + MAX_HOLD_SECS + 60 + 60);
    let i = compute(&s, 0, 7380, Agg::Integral, None).unwrap();
    assert!((i - 10.0 * covered as f64 / 3600.0).abs() < 1e-9);
    assert_eq!(value_at(&s, 60 + MAX_HOLD_SECS + 1), None);
}

#[test]
fn derived_figures() {
    let vals: HashMap<&str, Option<f64>> = HashMap::from([
        ("feed", Some(600.0)),
        ("rbd", Some(570.0)),
        ("be", Some(7200.0)),
        ("none", None),
        ("zero", Some(0.0)),
    ]);
    let d = |op, a: &str, b: &str, scale| DerivedDef {
        name: "x".into(),
        unit: String::new(),
        op,
        a: a.into(),
        b: b.into(),
        scale,
        decimals: 2,
    };
    assert_eq!(
        derive(&d(Op::PctDrop, "feed", "rbd", 1.0), &vals),
        Some(5.0)
    );
    assert_eq!(derive(&d(Op::Ratio, "be", "feed", 1.0), &vals), Some(12.0));
    assert_eq!(
        derive(&d(Op::Ratio, "rbd", "feed", 100.0), &vals),
        Some(95.0)
    );
    assert_eq!(derive(&d(Op::Ratio, "be", "zero", 1.0), &vals), None);
    assert_eq!(derive(&d(Op::Ratio, "be", "none", 1.0), &vals), None);
    assert_eq!(derive(&d(Op::Ratio, "be", "missing", 1.0), &vals), None);
}

#[test]
fn a_production_day_starts_with_its_first_shift() {
    assert_eq!(defs::parse_clock("06:00"), Some(360));
    assert_eq!(defs::parse_clock("22:30"), Some(1350));
    assert_eq!(defs::parse_clock("24:00"), None);
    // 2026-12-13 05:00 WIB is still the production day of 12 December.
    let q = DayQuery {
        date: None,
        tz: Some("Asia/Jakarta".into()),
        line: None,
    };
    let at_five = 1_797_094_800 + 5 * 3600;
    let (midnight, offset, _) = day(&q, 360, at_five).unwrap();
    assert_eq!(offset, 7 * 3600);
    assert_eq!(midnight, 1_797_094_800 - 86_400);
    let (midnight, ..) = day(&q, 360, at_five + 2 * 3600).unwrap();
    assert_eq!(midnight, 1_797_094_800);
    let bad = DayQuery {
        date: Some("13/12/2026".into()),
        tz: None,
        line: None,
    };
    assert!(day(&bad, 0, 0).is_err());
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
        "refinery",
        None,
        "sparkline",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn the_report_computes_shifts_and_the_day_from_the_history() {
    let s = Storage::new_in_memory().unwrap();
    let line = serde_json::json!({"production": {
    "line": "Line 1", "kind": "physical_refinery",
    "shifts": [{"name": "A", "start": "06:00"}, {"name": "B", "start": "14:00"}, "22:00"],
    "running": "refinery/on_line",
    "values": [
        {"id": "feed", "name": "Crude", "tag": "refinery/feed_tph", "agg": "integral", "unit": "t"},
        {"id": "rbd", "name": "RBD", "tag": "refinery/rbd_tph", "agg": "integral", "unit": "t"},
        {"id": "be", "name": "Earth", "tag": "refinery/be_kgh", "agg": "integral", "unit": "kg"},
        {"id": "fad", "name": "FAD", "tag": "refinery/fad_kgh", "agg": "integral", "unit": "t", "scale": 0.001},
        {"id": "vac", "name": "Vacuum", "tag": "refinery/vac", "agg": "avg"},
        {"id": "vac_off", "name": "Vacuum bad", "tag": "refinery/vac", "agg": "time_above", "limit": 4},
        {"name": "Missing", "tag": "refinery/nope"}
    ],
    "derived": [
        {"name": "Loss", "op": "pct_drop", "of": ["feed", "rbd"], "unit": "%"},
        {"name": "Earth per tonne", "op": "ratio", "of": ["be", "feed"], "unit": "kg/t"},
        {"name": "Broken", "op": "ratio", "of": ["feed", "nope"]}
    ]}});
    tag(&s, "on_line", "", 0, line).await;
    for (k, u) in [
        ("feed_tph", "t/h"),
        ("rbd_tph", "t/h"),
        ("be_kgh", "kg/h"),
        ("fad_kgh", "kg/h"),
        ("vac", "mbar"),
    ] {
        tag(&s, k, u, 1, serde_json::json!({})).await;
    }
    tag(
        &s,
        "steam_t",
        "t",
        0,
        serde_json::json!({"report": {"daily": "delta", "label": "Steam"}}),
    )
    .await;

    // A production day from 06:00 UTC, a sample a minute. The line stops for
    // an hour in shift B (feed 0, not running); the vacuum is lost for 30
    // minutes in shift C.
    let day0: i64 = 1_800_000_000 - 1_800_000_000 % 86_400 + 6 * 3600;
    let mut rows = Vec::new();
    for m in -20..(24 * 60) {
        let t = day0 + m * 60;
        let stopped = (10 * 60..11 * 60).contains(&m);
        let feed = if stopped { 0.0 } else { 25.0 };
        let vac = if (18 * 60..18 * 60 + 30).contains(&m) {
            7.0
        } else {
            2.5
        };
        for (k, v) in [
            ("on_line", if stopped { 0.0 } else { 1.0 }),
            ("feed_tph", feed),
            ("rbd_tph", feed * 0.95),
            ("be_kgh", feed * 12.0),
            ("fad_kgh", feed * 40.0),
            ("vac", vac),
            ("steam_t", 1000.0 + (m + 20) as f64 * 0.04),
        ] {
            rows.push(("refinery".to_string(), t, k.to_string(), v));
        }
    }
    s.insert_batch(&rows).await.unwrap();

    let sources = s.list_data_sources(None).await.unwrap();
    let d = defs::read(&sources);
    assert_eq!(d.lines.len(), 1);
    let l = &d.lines[0];
    assert_eq!(
        l.shifts.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
        ["A", "B", "Shift 3"]
    );
    assert_eq!(l.day_start_min(), 360);
    assert!(
        d.warnings.iter().any(|w| w.contains("refinery/nope")),
        "{:?}",
        d.warnings
    );
    assert!(
        d.warnings
            .iter()
            .any(|w| w.contains("names no value 'nope'")),
        "{:?}",
        d.warnings
    );
    let meters = crate::batch::defs::read(&sources).meters;

    let midnight = day0 - 6 * 3600;
    let now = day0 + 86_400 + 600;
    let r = report::compute_day(&s, &d, &meters, midnight, now)
        .await
        .unwrap();
    assert_eq!((r.from, r.to), (day0, day0 + 86_400));
    let lr = &r.lines[0];
    assert_eq!(lr.shifts.len(), 3);
    let val = |p: &report::PeriodReport, name: &str| {
        p.values
            .iter()
            .chain(&p.derived)
            .find(|c| c.name == name)
            .unwrap()
            .value
    };
    let close = |a: Option<f64>, b: f64| (a.unwrap() - b).abs() < 1e-6;
    // Shift A: 8 h at 25 t/h.
    assert!(
        close(val(&lr.shifts[0], "Crude"), 200.0),
        "{:?}",
        val(&lr.shifts[0], "Crude")
    );
    // Shift B: 7 h running.
    assert!(close(val(&lr.shifts[1], "Crude"), 175.0));
    assert!(close(lr.shifts[1].running_min.map(Some).unwrap(), 420.0));
    // The day: 23 h of feed, 5 % loss, 12 kg/t of earth, FAD scaled to tonnes.
    assert!(close(val(&lr.day, "Crude"), 575.0));
    assert!(close(val(&lr.day, "Loss"), 5.0));
    assert!(close(val(&lr.day, "Earth per tonne"), 12.0));
    assert!(close(val(&lr.day, "FAD"), 23.0));
    assert_eq!(val(&lr.day, "Missing"), None);
    assert_eq!(val(&lr.day, "Broken"), None);
    // Vacuum: 30 minutes above 4 mbar, in shift C only.
    assert!(close(val(&lr.shifts[2], "Vacuum bad"), 30.0));
    assert!(close(val(&lr.shifts[0], "Vacuum bad"), 0.0));
    let avg = val(&lr.day, "Vacuum").unwrap();
    assert!((avg - (2.5 + 4.5 * 30.0 / 1440.0)).abs() < 1e-6, "{avg}");
    assert!(lr.shifts.iter().all(|p| !p.partial));
    // The steam meter's day.
    assert!(
        (r.meters[0].delta.unwrap() - 1439.0 * 0.04).abs() < 0.05,
        "{:?}",
        r.meters[0]
    );

    // At 18:00, in shift B: B partial (4 h, one of them stopped), C empty.
    let mid = day0 + 12 * 3600;
    let r2 = report::compute_day(&s, &d, &meters, midnight, mid)
        .await
        .unwrap();
    let l2 = &r2.lines[0];
    assert!(l2.shifts[1].partial && l2.day.partial);
    assert!(close(val(&l2.shifts[1], "Crude"), 75.0));
    assert_eq!(val(&l2.shifts[2], "Crude"), None);

    // CSV and PDFs render.
    let csv = report::csv(&r, 0);
    assert!(csv.lines().count() > 30);
    assert!(csv.contains("\"Loss\",5.00"));
    let pdf = super::pdf::render_day(&r, "Line 1", 0, "UTC");
    assert!(pdf.starts_with(b"%PDF"));
    let shift = super::pdf::render_shift(lr, &lr.shifts[0], &r, "Line 1", 0, "UTC");
    assert!(shift.starts_with(b"%PDF"));
}
