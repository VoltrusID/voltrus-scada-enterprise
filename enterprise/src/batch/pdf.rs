//! The batch reports as PDF (A4, the add-on's PDF writer): the daily report
//! (summary per kind and unit, meters, then every batch) and the record of one
//! batch.

use crate::reports::render::pdf::{Font, MARGIN, Writer};

use super::report::{BatchRow, Cell, CheckResult, Report, UnitReport, local};

fn hm(ts: i64, offset: i64) -> String {
    local(ts, offset).get(11..16).unwrap_or("-").to_string()
}

fn mins(secs: f64) -> String {
    format!("{:.0} min", secs / 60.0)
}

fn cell(c: &Cell) -> String {
    if let Some(t) = &c.text {
        return t.clone();
    }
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
    let checked = u.batches.iter().any(|b| b.result.is_some());
    let n_vals = u
        .batches
        .first()
        .map_or(0, |b| b.values.len())
        .min(if checked { 4 } else { 5 });
    let mut cols: Vec<(f64, String, usize)> = vec![
        (0.0, u.title.clone(), 8),
        (44.0, "Start".into(), 11),
        (100.0, "End".into(), 11),
        (156.0, "Time".into(), 8),
    ];
    let mut x0 = 200.0;
    if checked {
        cols.push((x0, "Result".into(), 8));
        x0 += 40.0;
    }
    let first = u.batches.first();
    for i in 0..n_vals {
        let name = first.map(|b| b.values[i].name.clone()).unwrap_or_default();
        let wide = first.is_some_and(|b| b.values[i].text.is_some());
        cols.push((x0, name, if wide { 26 } else { 14 }));
        x0 += if wide { 92.0 } else { 60.0 };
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
            &format!("No {} ended in this range.", u.title.to_lowercase()),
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
        if checked {
            vals.push(b.result.as_deref().unwrap_or("-").to_uppercase());
        }
        vals.extend(b.values.iter().take(n_vals).map(cell));
        for ((x, h, n), v) in cols.iter().zip(vals.iter()) {
            let font = if h == "Result" && v == "FAIL" {
                Font::Bold
            } else {
                Font::Regular
            };
            w.text_in(font, MARGIN + x, w.y, 7.0, v, *n);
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
    let mut w = Writer::with_header(format!("{site} - {} - {range}", r.title));
    title_line(&mut w, &r.title, &range);
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y - 6.0,
        8.0,
        &format!(
            "Computed {} from the historian. Records that ended in the range; times are step changes of each unit's step tag.",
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
                &if k.passed + k.failed > 0 {
                    format!(
                        "{} ({} records: {} passed, {} failed)",
                        kind.replace('_', " "),
                        k.batches,
                        k.passed,
                        k.failed
                    )
                } else {
                    format!("{} ({} records)", kind.replace('_', " "), k.batches)
                },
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
                    "{}: {} records, average {}{}",
                    u.unit,
                    s.batches,
                    s.avg_cycle_secs.map_or("-".into(), mins),
                    if s.failed > 0 {
                        format!(", {} FAILED", s.failed)
                    } else {
                        String::new()
                    }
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
        w.heading(&format!("{}: {} records", u.unit, u.title));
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
    w.finish(&format!(
        "Voltrus SCADA Integrator - {}",
        r.title.to_lowercase()
    ))
}

fn limit_text(c: &super::report::ConditionResult) -> String {
    let d = c.decimals.clamp(0, 3) as usize;
    let u = if c.unit.is_empty() {
        String::new()
    } else {
        format!(" {}", c.unit)
    };
    match (c.min, c.max) {
        (Some(a), Some(b)) => format!("{a:.d$} to {b:.d$}{u}"),
        (Some(a), None) => format!(">= {a:.d$}{u}"),
        (None, Some(b)) => format!("<= {b:.d$}{u}"),
        (None, None) => "-".into(),
    }
}

fn verdict(c: &CheckResult) -> &'static str {
    match c.pass {
        Some(true) => "PASS",
        Some(false) if !c.ran => "FAIL (not run)",
        Some(false) => "FAIL",
        None => "not in program",
    }
}

/// The record of one batch: times, every step, every value, the checks with
/// their verdict and a sign-off block.
pub fn render_batch(
    unit: &UnitReport,
    b: &BatchRow,
    site: &str,
    offset: i64,
    tz_label: &str,
) -> Vec<u8> {
    let number = b.number.map_or("-".into(), |n| format!("{n:.0}"));
    let title = &unit.title;
    let mut w = Writer::with_header(format!(
        "{site} - {title} record - {} no. {number}",
        unit.unit
    ));
    title_line(
        &mut w,
        &format!("{title} record: {} no. {number}", unit.unit),
        &format!(
            "{} to {} ({tz_label}), {}",
            local(b.start, offset),
            b.end.map_or("running".into(), |e| local(e, offset)),
            mins(b.duration_secs as f64)
        ),
    );
    // The verdict first, where an auditor looks.
    if let Some(res) = &b.result {
        w.y -= 10.0;
        let pass = res == "pass";
        let rgb = if pass {
            (0.88, 0.94, 0.89)
        } else {
            (0.98, 0.86, 0.86)
        };
        w.fill_rect(MARGIN, w.y - 26.0, 499.0, 34.0, rgb);
        w.text_in(
            Font::Bold,
            MARGIN + 10.0,
            w.y - 14.0,
            15.0,
            if pass {
                "RESULT: PASSED"
            } else {
                "RESULT: FAILED"
            },
            40,
        );
        w.text_in(
            Font::Regular,
            MARGIN + 190.0,
            w.y - 14.0,
            9.0,
            if pass {
                "every required check held its conditions for the required time"
            } else {
                "a required check did not hold: repeat before the equipment is used"
            },
            90,
        );
        w.y -= 34.0;
    }
    let named: Vec<&Cell> = b.values.iter().filter(|c| c.text.is_some()).collect();
    if !named.is_empty() {
        w.y -= 6.0;
        for c in named {
            w.need(14.0);
            w.text_in(Font::Regular, MARGIN, w.y, 10.0, &c.name, 30);
            w.text_in(Font::Bold, MARGIN + 120.0, w.y, 10.0, &cell(c), 60);
            w.y -= 14.0;
        }
    }
    if !b.checks.is_empty() {
        w.heading("Checks: temperature x time x concentration");
        let cols = [
            (0.0, "Step / condition"),
            (170.0, "Required"),
            (260.0, "Reached"),
            (340.0, "Held / required"),
            (440.0, "Verdict"),
        ];
        for (x, h) in cols {
            w.text_in(Font::Bold, MARGIN + x, w.y, 8.0, h, 30);
        }
        w.y -= 4.0;
        w.rule(w.y, 0.75);
        w.y -= 11.0;
        for c in &b.checks {
            w.need(14.0 + 11.0 * c.conditions.len() as f64);
            w.text_in(Font::Bold, MARGIN, w.y, 9.0, &c.name, 34);
            let held = format!(
                "{:.1} / {} min",
                c.held_secs as f64 / 60.0,
                c.need_secs
                    .map_or("-".into(), |n| format!("{:.1}", n / 60.0))
            );
            if c.ran {
                w.text_in(Font::Mono, MARGIN + 340.0, w.y, 8.5, &held, 22);
            }
            w.text_in(Font::Bold, MARGIN + 440.0, w.y, 9.0, verdict(c), 18);
            w.y -= 11.0;
            if c.ran {
                for k in &c.conditions {
                    let d = k.decimals.clamp(0, 3) as usize;
                    w.text_in(Font::Regular, MARGIN + 10.0, w.y, 8.5, &k.name, 34);
                    w.text_in(Font::Mono, MARGIN + 170.0, w.y, 8.5, &limit_text(k), 18);
                    let reached = k
                        .reached
                        .map_or("-".into(), |v| format!("{v:.d$} {}", k.unit));
                    w.text_in(Font::Mono, MARGIN + 260.0, w.y, 8.5, &reached, 16);
                    w.y -= 11.0;
                }
                w.text_in(
                    Font::Regular,
                    MARGIN + 10.0,
                    w.y,
                    7.5,
                    &format!("step ran {}", mins(c.step_secs as f64)),
                    40,
                );
                w.y -= 12.0;
            }
        }
        for l in crate::reports::render::pdf::wrap(
            "Held: time every condition was met at once during the step (from the historian, values held until the next sample). Reached: the best value in the step.",
            130,
        ) {
            w.text_in(Font::Regular, MARGIN, w.y - 2.0, 7.5, &l, 135);
            w.y -= 10.0;
        }
    }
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
    let numbers: Vec<&Cell> = b.values.iter().filter(|c| c.text.is_none()).collect();
    if !numbers.is_empty() {
        w.heading("Values");
        for c in numbers {
            w.need(12.0);
            w.text_in(Font::Regular, MARGIN, w.y, 9.0, &c.name, 40);
            w.text_in(Font::Mono, MARGIN + 220.0, w.y, 9.0, &cell(c), 24);
            w.y -= 12.0;
        }
    }
    w.y -= 18.0;
    w.need(110.0);
    w.heading("Sign-off");
    let lines: &[&str] = if b.result.is_some() {
        &[
            "Operator:  ______________________________    Date / time: ________________",
            "Checked by (QA):  _______________________    Date / time: ________________",
            "Equipment released for production:   [ ] yes    [ ] no, repeat the run",
        ]
    } else {
        &["Checked by: ______________________    Date: ____________"]
    };
    for l in lines {
        w.text_in(Font::Regular, MARGIN, w.y, 9.5, l, 110);
        w.y -= 24.0;
    }
    w.finish(&format!(
        "Voltrus SCADA Integrator - {} record",
        title.to_lowercase()
    ))
}
