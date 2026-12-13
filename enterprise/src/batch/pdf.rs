//! The batch reports as PDF (A4, the add-on's PDF writer): the daily report
//! (summary per kind and unit, meters, then every batch) and the record of one
//! batch.

use crate::reports::render::pdf::{Font, MARGIN, Writer};

use super::report::{BatchRow, Cell, Report, UnitReport, local};

fn hm(ts: i64, offset: i64) -> String {
    local(ts, offset).get(11..16).unwrap_or("-").to_string()
}

fn mins(secs: f64) -> String {
    format!("{:.0} min", secs / 60.0)
}

fn cell(c: &Cell) -> String {
    match c.value {
        Some(v) => {
            let d = c.decimals.clamp(0, 4) as usize;
            if c.unit.is_empty() {
                format!("{v:.d$}")
            } else {
                format!("{v:.d$} {}", c.unit)
            }
        }
        None => "-".into(),
    }
}

fn title_line(w: &mut Writer, title: &str, sub: &str) {
    w.text_in(Font::Bold, MARGIN, w.y, 16.0, title, 70);
    w.y -= 18.0;
    w.text_in(Font::Regular, MARGIN, w.y, 9.0, sub, 110);
    w.y -= 6.0;
}

fn batch_table(w: &mut Writer, u: &UnitReport, offset: i64) {
    // Batch, start, end, minutes, then up to five values.
    let n_vals = u.batches.first().map_or(0, |b| b.values.len()).min(5);
    let mut cols: Vec<(f64, String, usize)> = vec![
        (0.0, "Batch".into(), 8),
        (44.0, "Start".into(), 11),
        (100.0, "End".into(), 11),
        (156.0, "Cycle".into(), 8),
    ];
    let first = u.batches.first();
    for i in 0..n_vals {
        let name = first.map(|b| b.values[i].name.clone()).unwrap_or_default();
        cols.push((200.0 + i as f64 * 60.0, name, 14));
    }
    let header = |w: &mut Writer| {
        for (x, h, n) in &cols {
            w.text_in(Font::Bold, MARGIN + x, w.y, 7.0, h, *n);
        }
        w.y -= 4.0;
        w.rule(w.y, 0.75);
        w.y -= 9.0;
    };
    w.need(40.0);
    header(w);
    if u.batches.is_empty() {
        w.text_in(
            Font::Regular,
            MARGIN,
            w.y,
            8.0,
            "No batch ended in this range.",
            80,
        );
        w.y -= 11.0;
    }
    for b in &u.batches {
        if w.y < 80.0 {
            w.new_page();
            header(w);
        }
        let mut vals = vec![
            b.number.map_or("-".into(), |n| format!("{n:.0}")),
            local(b.start, offset).get(5..16).unwrap_or("-").to_string(),
            b.end
                .map(|e| local(e, offset).get(5..16).unwrap_or("-").to_string())
                .unwrap_or_else(|| "running".into()),
            mins(b.duration_secs as f64),
        ];
        vals.extend(b.values.iter().take(n_vals).map(cell));
        for ((x, _, n), v) in cols.iter().zip(vals.iter()) {
            w.text_in(Font::Regular, MARGIN + x, w.y, 7.0, v, *n);
        }
        w.y -= 9.0;
        let steps = b
            .steps
            .iter()
            .map(|s| format!("{} {}", s.name, mins(s.secs as f64)))
            .collect::<Vec<_>>()
            .join(" | ");
        w.text_in(Font::Regular, MARGIN + 44.0, w.y, 6.0, &steps, 160);
        w.y -= 9.0;
    }
}

/// The daily (or any range) report.
pub fn render_report(r: &Report, site: &str, offset: i64, tz_label: &str) -> Vec<u8> {
    let range = format!(
        "{} to {} ({tz_label})",
        local(r.from, offset).get(..16).unwrap_or("-"),
        local(r.to, offset).get(..16).unwrap_or("-")
    );
    let mut w = Writer::with_header(format!("{site} - Batch report - {range}"));
    title_line(&mut w, "Batch report", &range);
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y - 6.0,
        8.0,
        &format!(
            "Computed {} from the historian. Batches that ended in the range; times are step changes of each unit's step tag.",
            local(r.computed_at, offset)
        ),
        125,
    );
    w.y -= 14.0;

    if !r.kinds.is_empty() {
        w.heading("Summary");
        for k in &r.kinds {
            w.need(30.0);
            let kind = if k.kind.is_empty() { "units" } else { &k.kind };
            w.text_in(
                Font::Bold,
                MARGIN,
                w.y,
                9.5,
                &format!("{} ({} batches)", kind.replace('_', " "), k.batches),
                80,
            );
            w.y -= 12.0;
            let line = k
                .values
                .iter()
                .map(|c| format!("{} {}", c.name, cell(c)))
                .collect::<Vec<_>>()
                .join(", ");
            for l in crate::reports::render::pdf::wrap(&line, 120) {
                w.text_in(Font::Regular, MARGIN + 8.0, w.y, 8.5, &l, 125);
                w.y -= 11.0;
            }
        }
        for u in &r.units {
            w.need(24.0);
            let s = &u.summary;
            let steps = s
                .avg_step_secs
                .iter()
                .map(|t| format!("{} {}", t.name, mins(t.secs as f64)))
                .collect::<Vec<_>>()
                .join(", ");
            w.text_in(
                Font::Regular,
                MARGIN,
                w.y,
                8.0,
                &format!(
                    "{}: {} batches, cycle {}",
                    u.unit,
                    s.batches,
                    s.avg_cycle_secs.map_or("-".into(), mins)
                ),
                60,
            );
            w.text_in(Font::Regular, MARGIN + 170.0, w.y, 6.5, &steps, 120);
            w.y -= 11.0;
        }
    }

    if !r.meters.is_empty() {
        w.heading("Utilities");
        for m in &r.meters {
            w.need(12.0);
            let d = m.delta.map_or("-".into(), |d| format!("{d:.0} {}", m.unit));
            w.text_in(
                Font::Regular,
                MARGIN,
                w.y,
                8.5,
                &format!(
                    "{}: {d} (meter {} to {})",
                    m.label,
                    m.first.map_or("-".into(), |v| format!("{v:.0}")),
                    m.last.map_or("-".into(), |v| format!("{v:.0}"))
                ),
                120,
            );
            w.y -= 11.0;
        }
    }

    for u in &r.units {
        w.heading(&format!("{} batches", u.unit));
        batch_table(&mut w, u, offset);
    }

    if !r.warnings.is_empty() {
        w.heading("Notes");
        for n in &r.warnings {
            for l in crate::reports::render::pdf::wrap(n, 120) {
                w.need(11.0);
                w.text_in(Font::Regular, MARGIN, w.y, 8.0, &l, 125);
                w.y -= 10.0;
            }
        }
    }
    w.finish("Voltrus SCADA Integrator - batch report")
}

/// The record of one batch: times, every step and every value.
pub fn render_batch(
    unit: &UnitReport,
    b: &BatchRow,
    site: &str,
    offset: i64,
    tz_label: &str,
) -> Vec<u8> {
    let number = b.number.map_or("-".into(), |n| format!("{n:.0}"));
    let mut w = Writer::with_header(format!(
        "{site} - Batch record - {} batch {number}",
        unit.unit
    ));
    title_line(
        &mut w,
        &format!("Batch record: {} batch {number}", unit.unit),
        &format!(
            "{} to {} ({tz_label}), {}",
            local(b.start, offset),
            b.end.map_or("running".into(), |e| local(e, offset)),
            mins(b.duration_secs as f64)
        ),
    );
    w.heading("Steps");
    let mut t = b.start;
    for s in &b.steps {
        w.need(12.0);
        w.text_in(Font::Regular, MARGIN, w.y, 9.0, &s.name, 40);
        w.text_in(
            Font::Regular,
            MARGIN + 220.0,
            w.y,
            9.0,
            &mins(s.secs as f64),
            12,
        );
        w.text_in(
            Font::Regular,
            MARGIN + 290.0,
            w.y,
            8.0,
            &format!("from about {}", hm(t, offset)),
            20,
        );
        t += s.secs;
        w.y -= 12.0;
    }
    w.heading("Values");
    for c in &b.values {
        w.need(12.0);
        w.text_in(Font::Regular, MARGIN, w.y, 9.0, &c.name, 40);
        w.text_in(Font::Mono, MARGIN + 220.0, w.y, 9.0, &cell(c), 24);
        w.y -= 12.0;
    }
    w.y -= 20.0;
    w.need(40.0);
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y,
        9.0,
        "Checked by: ______________________    Date: ____________",
        90,
    );
    w.finish("Voltrus SCADA Integrator - batch record")
}
