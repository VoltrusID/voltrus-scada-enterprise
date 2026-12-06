//! The per-order energy report as a PDF (A4, the add-on's PDF writer).

use crate::reports::render::pdf::{Font, MARGIN, Writer};

use super::report::Report;

fn local(ts: Option<i64>, offset: i64) -> String {
    let Some(ts) = ts else { return "-".into() };
    let Ok(t) = time::OffsetDateTime::from_unix_timestamp(ts + offset) else {
        return "-".into();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year(),
        t.month() as u8,
        t.day(),
        t.hour(),
        t.minute()
    )
}

fn f(v: Option<f64>, dp: usize) -> String {
    v.map(|v| group(v, dp)).unwrap_or_else(|| "-".into())
}

/// Thousands separators: 12,345.6.
fn group(v: f64, dp: usize) -> String {
    let s = format!("{:.dp$}", v.abs());
    let (int, frac) = s
        .split_once('.')
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((&s, None));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(fr) = frac {
        out.push('.');
        out.push_str(fr);
    }
    if v < 0.0 && v.abs() >= 0.5 * 10f64.powi(-(dp as i32)) {
        out.insert(0, '-');
    }
    out
}

pub fn render(r: &Report, site: &str, offset: i64, tz_label: &str) -> Vec<u8> {
    let range = format!(
        "{} to {} ({tz_label})",
        local(Some(r.from), offset),
        local(Some(r.to), offset)
    );
    let mut w = Writer::with_header(format!("{site} - Energy per work order - {range}"));
    w.text_in(Font::Bold, MARGIN, w.y, 16.0, "Energy per work order", 60);
    w.y -= 18.0;
    w.text_in(Font::Regular, MARGIN, w.y, 9.0, &range, 100);
    w.y -= 12.0;
    let computed = format!(
        "Computed {} from the historian's raw meter samples. Recomputing later gives the same result unless data or orders changed.",
        local(Some(r.computed_at), offset)
    );
    for line in crate::reports::render::pdf::wrap(&computed, 120) {
        w.text_in(Font::Regular, MARGIN, w.y, 8.0, &line, 125);
        w.y -= 10.0;
    }
    w.y -= 6.0;

    w.heading("Lines");
    for l in &r.lines {
        w.need(40.0);
        w.text_in(Font::Bold, MARGIN, w.y, 9.5, &l.name, 80);
        w.y -= 12.0;
        let cur = l.currency.clone().unwrap_or_default();
        let line1 = format!(
            "{} orders, {} good {}s, {} kWh in orders ({} kWh/{}), paused {} kWh",
            l.orders,
            group(l.qty_good, 0),
            l.unit,
            group(l.order_kwh, 1),
            f(l.kwh_per_good_unit, 4),
            l.unit,
            group(l.paused_kwh, 1),
        );
        let line2 = format!(
            "Changeover {} kWh{}, idle {} kWh{}{}",
            group(l.changeover_kwh, 1),
            l.changeover_cost
                .map(|c| format!(" ({cur} {})", group(c, 0)))
                .unwrap_or_default(),
            group(l.idle_kwh, 1),
            l.idle_cost
                .map(|c| format!(" ({cur} {})", group(c, 0)))
                .unwrap_or_default(),
            l.co2_kg
                .map(|c| format!(", CO2 {} kg (all energy of the line)", group(c, 0)))
                .unwrap_or_default(),
        );
        for s in [line1, line2] {
            w.text_in(Font::Regular, MARGIN + 8.0, w.y, 8.5, &s, 120);
            w.y -= 11.0;
        }
    }

    w.heading("Orders");
    // Order, product, start, run h, good, kWh, kWh/unit, peak kW, cost, vs base, quality
    let cols: [(f64, &str, usize); 11] = [
        (0.0, "Order", 16),
        (70.0, "Product", 20),
        (160.0, "Start", 16),
        (226.0, "Run h", 6),
        (254.0, "Good", 9),
        (296.0, "kWh", 10),
        (342.0, "kWh/unit", 9),
        (384.0, "Peak kW", 8),
        (420.0, "Cost", 13),
        (474.0, "vs base", 8),
        (508.0, "Quality", 10),
    ];
    let header = |w: &mut Writer| {
        for (x, h, n) in cols {
            w.text_in(Font::Bold, MARGIN + x, w.y, 7.0, h, n);
        }
        w.y -= 4.0;
        w.rule(w.y, 0.75);
        w.y -= 9.0;
    };
    header(&mut w);
    if r.orders.is_empty() {
        w.text_in(
            Font::Regular,
            MARGIN,
            w.y,
            9.0,
            "No orders ran in this range.",
            80,
        );
        w.y -= 12.0;
    }
    for o in &r.orders {
        if w.y < 80.0 {
            w.new_page();
            header(&mut w);
        }
        let vals = [
            o.ext_id.clone(),
            o.product.clone(),
            local(o.start, offset),
            format!("{:.2}", o.runtime_secs as f64 / 3600.0),
            group(o.qty_good, 0),
            group(o.kwh, 1),
            f(o.kwh_per_good_unit, 4),
            f(o.peak_kw, 0),
            o.cost
                .map(|c| format!("{} {}", o.currency.clone().unwrap_or_default(), group(c, 0)))
                .unwrap_or_else(|| "-".into()),
            o.vs_baseline_pct
                .map(|p| format!("{p:+.1}%"))
                .unwrap_or_else(|| "-".into()),
            if o.running {
                "running".into()
            } else {
                o.quality.to_string()
            },
        ];
        for ((x, _, n), v) in cols.iter().zip(vals.iter()) {
            w.text_in(Font::Regular, MARGIN + x, w.y, 7.0, v, *n);
        }
        w.y -= 10.0;
        let mut notes = Vec::new();
        if !o.bands.is_empty() && o.bands.len() > 1 {
            notes.push(
                o.bands
                    .iter()
                    .map(|(k, b)| format!("{k} {} kWh", group(b.kwh, 1)))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        if o.changeover_kwh > 0.0 {
            notes.push(format!(
                "changeover before: {} kWh",
                group(o.changeover_kwh, 1)
            ));
        }
        if o.paused_kwh > 0.0 {
            notes.push(format!("paused: {} kWh", group(o.paused_kwh, 1)));
        }
        if let Some(c) = o.co2_kg {
            notes.push(format!("CO2 {} kg", group(c, 1)));
        }
        if o.qty_good <= 0.0 {
            notes.push("no good units: kWh/unit not defined".into());
        }
        if o.gap_secs > 0 {
            notes.push(format!(
                "meter gap {} min, {} kWh estimated",
                o.gap_secs / 60,
                group(o.kwh_estimated, 1)
            ));
        }
        if o.missing_secs > 0 {
            notes.push(format!("no meter data for {} min", o.missing_secs / 60));
        }
        if !notes.is_empty() {
            w.text_in(
                Font::Regular,
                MARGIN + 8.0,
                w.y,
                6.5,
                &notes.join("; "),
                150,
            );
            w.y -= 10.0;
        }
    }

    w.heading("Meters (check: allocated = metered)");
    for m in &r.meters {
        w.need(12.0);
        w.text_in(
            Font::Regular,
            MARGIN,
            w.y,
            8.0,
            &format!(
                "{}: metered {} kWh, allocated {} kWh, across gaps {} kWh, no data {} min",
                m.name,
                group(m.metered_kwh, 2),
                group(m.allocated_kwh, 2),
                group(m.kwh_estimated, 2),
                m.missing_secs / 60
            ),
            130,
        );
        w.y -= 11.0;
    }
    for warn in &r.warnings {
        w.need(12.0);
        w.text_in(Font::Regular, MARGIN, w.y, 7.5, warn, 140);
        w.y -= 10.0;
    }

    w.heading("Method");
    for s in [
        "Energy is the meter counter difference over each order's running time; paused time, changeover between orders and idle time are listed separately, not added to an order.",
        "A meter that feeds several lines is split by the line's rule: runtime (equal shares among the orders running), quantity (by production rate) or fixed shares.",
        "Cost uses the line's time-of-use tariff, band by band. Peak kW is the highest average over one demand interval while the order ran.",
        "Quality 'estimated': part of the energy was read across a gap in the meter samples (spread evenly over the gap). 'incomplete': no meter data for part of the run.",
        "Baseline: the product's configured kWh per unit, else its best clean order in this report.",
    ] {
        for line in crate::reports::render::pdf::wrap(s, 120) {
            w.need(10.0);
            w.text_in(Font::Regular, MARGIN, w.y, 7.5, &line, 125);
            w.y -= 9.5;
        }
    }
    w.finish("Voltrus SCADA - energy per work order")
}

#[cfg(test)]
mod tests {
    #[test]
    fn grouping() {
        assert_eq!(super::group(1234567.891, 1), "1,234,567.9");
        assert_eq!(super::group(12.0, 0), "12");
        assert_eq!(super::group(-1500.0, 0), "-1,500");
    }
}
