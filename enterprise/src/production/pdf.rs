//! The production reports as PDF (A4, the add-on's PDF writer): the daily
//! report (a column per shift and the day) and one shift's report.

use crate::batch::report::{Cell, local};
use crate::reports::render::pdf::{Font, MARGIN, PAGE_W, Writer};

use super::report::{LineReport, PeriodReport, Report};

fn num(c: &Cell) -> String {
    match c.value {
        Some(v) => format!("{v:.*}", c.decimals.clamp(0, 4) as usize),
        None => "-".into(),
    }
}

fn hm(ts: i64, offset: i64) -> String {
    local(ts, offset).get(11..16).unwrap_or("-").to_string()
}

/// Right-aligned monospaced text ending at `right`.
fn right(w: &mut Writer, right: f64, size: f64, s: &str) {
    let width = s.chars().count() as f64 * size * 0.6;
    w.text_in(Font::Mono, right - width, w.y, size, s, 24);
}

fn rows(p: &PeriodReport) -> Vec<Cell> {
    let mut out = Vec::new();
    if let Some(m) = p.running_min {
        out.push(Cell {
            name: "Running".into(),
            unit: "min".into(),
            value: Some(m),
            decimals: 0,
            text: None,
        });
    }
    out.extend(p.values.iter().cloned());
    out
}

/// One table: a row per figure, a column per period.
fn table(w: &mut Writer, title: &str, periods: &[&PeriodReport], derived: bool, offset: i64) {
    let label_w = 190.0;
    let unit_w = 44.0;
    let col_w = (PAGE_W - 2.0 * MARGIN - label_w - unit_w) / periods.len() as f64;
    let header = |w: &mut Writer| {
        w.text_in(Font::Bold, MARGIN, w.y, 8.0, title, 50);
        for (i, p) in periods.iter().enumerate() {
            let r = MARGIN + label_w + unit_w + (i + 1) as f64 * col_w;
            let label = if p.partial {
                format!("{} *", p.name)
            } else {
                p.name.clone()
            };
            let width = label.chars().count() as f64 * 8.0 * 0.55;
            w.text_in(Font::Bold, r - width, w.y, 8.0, &label, 20);
        }
        w.y -= 9.0;
        for (i, p) in periods.iter().enumerate() {
            let r = MARGIN + label_w + unit_w + (i + 1) as f64 * col_w;
            let span = format!("{}-{}", hm(p.from, offset), hm(p.to, offset));
            let width = span.chars().count() as f64 * 6.5 * 0.55;
            w.text_in(Font::Regular, r - width, w.y, 6.5, &span, 20);
        }
        w.y -= 4.0;
        w.rule(w.y, 0.75);
        w.y -= 10.0;
    };
    w.need(60.0);
    header(w);
    let n = if derived {
        periods[0].derived.len()
    } else {
        rows(periods[0]).len()
    };
    for k in 0..n {
        if w.y < 80.0 {
            w.new_page();
            header(w);
        }
        let cells: Vec<Cell> = periods
            .iter()
            .map(|p| {
                if derived {
                    p.derived[k].clone()
                } else {
                    rows(p)[k].clone()
                }
            })
            .collect();
        w.text_in(Font::Regular, MARGIN, w.y, 8.0, &cells[0].name, 44);
        w.text_in(
            Font::Regular,
            MARGIN + label_w,
            w.y,
            7.0,
            &cells[0].unit,
            10,
        );
        for (i, c) in cells.iter().enumerate() {
            right(
                w,
                MARGIN + label_w + unit_w + (i + 1) as f64 * col_w,
                8.0,
                &num(c),
            );
        }
        w.y -= 11.0;
    }
}

fn line_tables(w: &mut Writer, l: &LineReport, offset: i64) {
    let mut periods: Vec<&PeriodReport> = l.shifts.iter().collect();
    periods.push(&l.day);
    table(w, "Production and consumption", &periods, false, offset);
    w.y -= 8.0;
    table(w, "Key figures", &periods, true, offset);
}

/// The daily report: every line's shifts and day, then the day's meters.
pub fn render_day(r: &Report, site: &str, offset: i64, tz_label: &str) -> Vec<u8> {
    render_day_titled(r, site, offset, tz_label, None)
}

/// The daily report with its own title (one line's report).
pub fn render_day_titled(
    r: &Report,
    site: &str,
    offset: i64,
    tz_label: &str,
    title: Option<&str>,
) -> Vec<u8> {
    let range = format!(
        "{} to {} ({tz_label})",
        local(r.from, offset).get(..16).unwrap_or("-"),
        local(r.to, offset).get(..16).unwrap_or("-")
    );
    let title = title.unwrap_or("Daily production report");
    let mut w = Writer::with_header(format!("{site} - {title} - {range}"));
    w.text_in(Font::Bold, MARGIN, w.y, 16.0, title, 60);
    w.y -= 18.0;
    w.text_in(Font::Regular, MARGIN, w.y, 9.0, &range, 110);
    w.y -= 12.0;
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y,
        8.0,
        &format!(
            "Computed {} from the historian. Flows integrated over time, averages time-weighted. * = still running.",
            local(r.computed_at, offset)
        ),
        125,
    );
    w.y -= 6.0;
    for l in &r.lines {
        w.heading(&l.line);
        line_tables(&mut w, l, offset);
    }
    if !r.meters.is_empty() {
        w.heading("Utility meters (production day)");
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
    w.finish("Voltrus SCADA Integrator - production report")
}

/// One shift's report, for the shift handover: its figures next to the day
/// so far, and a sign-off line.
pub fn render_shift(
    l: &LineReport,
    p: &PeriodReport,
    r: &Report,
    site: &str,
    offset: i64,
    tz_label: &str,
) -> Vec<u8> {
    let span = format!(
        "{} to {} ({tz_label}){}",
        local(p.from, offset).get(..16).unwrap_or("-"),
        local(p.to, offset).get(..16).unwrap_or("-"),
        if p.partial { ", still running" } else { "" }
    );
    let mut w = Writer::with_header(format!("{site} - Shift report - {} {}", l.line, p.name));
    w.text_in(
        Font::Bold,
        MARGIN,
        w.y,
        16.0,
        &format!("Shift report: {} {}", l.line, p.name),
        60,
    );
    w.y -= 18.0;
    w.text_in(Font::Regular, MARGIN, w.y, 9.0, &span, 110);
    w.y -= 6.0;
    w.heading("Figures");
    let periods = [p, &l.day];
    table(
        &mut w,
        "Production and consumption",
        &periods,
        false,
        offset,
    );
    w.y -= 8.0;
    table(&mut w, "Key figures", &periods, true, offset);
    w.y -= 30.0;
    w.need(60.0);
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y,
        9.0,
        "Handed over by: ______________________    Taken over by: ______________________",
        100,
    );
    w.y -= 20.0;
    w.text_in(
        Font::Regular,
        MARGIN,
        w.y,
        9.0,
        "Remarks: ____________________________________________________________________",
        100,
    );
    let _ = r;
    w.finish("Voltrus SCADA Integrator - shift report")
}
