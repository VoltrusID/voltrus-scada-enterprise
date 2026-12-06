//! Work-order context from any source, as events.
//!
//! Every source (Voltrus MES webhooks, a PLC tag pair, the REST API, operator
//! entry on the HMI, a CSV import) is turned into [`OrderEvent`]s, stored
//! once each (keyed, so replays and retries add nothing) and folded into the
//! order's running segments and quantities by [`fold`]. Folding sorts by
//! time, so events that arrive late or out of order give the same result.
//!
//! An order runs on a line while at least one of its stations runs. Stations
//! are the MES stations (several operations of one order on one line); other
//! sources have one implicit station. Quantities: each station's good and
//! reject are summed; the order's are the station with the highest operation
//! sequence (the last step of the routing on that line), else the station
//! with the most good units.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Start,
    Pause,
    Resume,
    End,
    /// Quantities only (added to the station's totals).
    Qty,
    /// Absolute totals for the order, replacing what the stations reported
    /// (full records from the API, CSV or an operator correction).
    SetQty,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::Start => "start",
            EventKind::Pause => "pause",
            EventKind::Resume => "resume",
            EventKind::End => "end",
            EventKind::Qty => "qty",
            EventKind::SetQty => "set_qty",
        }
    }

    pub fn parse(s: &str) -> Option<EventKind> {
        Some(match s {
            "start" | "started" => EventKind::Start,
            "pause" | "paused" => EventKind::Pause,
            "resume" | "resumed" => EventKind::Resume,
            "end" | "completed" | "complete" | "stop" => EventKind::End,
            "qty" | "qty_reported" => EventKind::Qty,
            "set_qty" => EventKind::SetQty,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    VoltrusMes,
    PlcTag,
    Api,
    Hmi,
    Csv,
    Demo,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::VoltrusMes => "voltrus_mes",
            Source::PlcTag => "plc_tag",
            Source::Api => "api",
            Source::Hmi => "hmi",
            Source::Csv => "csv",
            Source::Demo => "demo",
        }
    }

    pub fn parse(s: &str) -> Source {
        match s {
            "voltrus_mes" => Source::VoltrusMes,
            "plc_tag" => Source::PlcTag,
            "hmi" => Source::Hmi,
            "csv" => Source::Csv,
            "demo" => Source::Demo,
            _ => Source::Api,
        }
    }
}

/// One stored event of one order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OrderEvent {
    pub kind: EventKind,
    pub ts: i64,
    #[serde(default)]
    pub station: String,
    #[serde(default)]
    pub op_seq: Option<i64>,
    #[serde(default)]
    pub qty_good: f64,
    #[serde(default)]
    pub qty_reject: f64,
}

/// An order's state after its events.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Folded {
    pub segments: Vec<(i64, i64)>,
    /// Start of the segment still running, if any.
    pub open_since: Option<i64>,
    pub start: Option<i64>,
    /// Last end, when nothing runs any more.
    pub end: Option<i64>,
    pub qty_good: f64,
    pub qty_reject: f64,
}

impl Folded {
    pub fn running(&self) -> bool {
        self.open_since.is_some()
    }

    /// Segments with the running one closed at `now`.
    pub fn segments_until(&self, now: i64) -> Vec<(i64, i64)> {
        let mut s = self.segments.clone();
        if let Some(o) = self.open_since
            && now > o
        {
            s.push((o, now));
        }
        s
    }
}

/// Fold events (any order) into segments and quantities.
pub fn fold(events: &[OrderEvent]) -> Folded {
    let mut ev: Vec<&OrderEvent> = events.iter().collect();
    // Stable: same-second events keep their arrival order, but an end or a
    // pause sorts before a start in the same second (back-to-back stations).
    ev.sort_by_key(|e| {
        (
            e.ts,
            match e.kind {
                EventKind::Pause | EventKind::End => 0,
                _ => 1,
            },
        )
    });
    let mut out = Folded::default();
    let mut running: BTreeSet<&str> = BTreeSet::new();
    let mut stations: BTreeMap<&str, (Option<i64>, f64, f64)> = BTreeMap::new();
    let mut set_qty: Option<(f64, f64)> = None;
    for e in ev {
        let st = e.station.as_str();
        match e.kind {
            EventKind::Start | EventKind::Resume => {
                if running.is_empty() {
                    out.open_since = Some(e.ts);
                    out.end = None;
                }
                running.insert(st);
                out.start = Some(out.start.map_or(e.ts, |s| s.min(e.ts)));
            }
            EventKind::Pause | EventKind::End => {
                if running.remove(st)
                    && running.is_empty()
                    && let Some(o) = out.open_since.take()
                    && e.ts > o
                {
                    out.segments.push((o, e.ts));
                }
                if e.kind == EventKind::End && running.is_empty() {
                    out.end = Some(e.ts);
                }
            }
            EventKind::Qty => {}
            EventKind::SetQty => set_qty = Some((e.qty_good, e.qty_reject)),
        }
        if e.kind != EventKind::SetQty
            && (e.qty_good != 0.0 || e.qty_reject != 0.0 || e.op_seq.is_some())
        {
            let s = stations.entry(st).or_insert((None, 0.0, 0.0));
            if e.op_seq.is_some() {
                s.0 = e.op_seq;
            }
            s.1 += e.qty_good;
            s.2 += e.qty_reject;
        }
    }
    let last = stations
        .values()
        .max_by(|a, b| {
            a.0.unwrap_or(i64::MIN)
                .cmp(&b.0.unwrap_or(i64::MIN))
                .then(a.1.total_cmp(&b.1))
        })
        .copied();
    if let Some((_, g, r)) = last {
        out.qty_good = g;
        out.qty_reject = r;
    }
    if let Some((g, r)) = set_qty {
        out.qty_good = g;
        out.qty_reject = r;
    }
    out
}

// ── CSV import ──

/// A row of an imported CSV, as an order record or as MES production events.
#[derive(Debug, Clone, PartialEq)]
pub struct CsvItem {
    pub ext_id: String,
    pub line: String,
    pub product: String,
    pub key: String,
    pub event: OrderEvent,
}

/// Split one CSV line (RFC 4180 quotes).
fn split_csv(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut q = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, q) {
            ('"', true) if chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            ('"', _) => q = !q,
            (',', false) => out.push(std::mem::take(&mut cur)),
            (c, _) => cur.push(c),
        }
    }
    out.push(cur);
    out.into_iter().map(|s| s.trim().to_string()).collect()
}

/// RFC 3339 / ISO 8601 (`2026-11-02T08:00:00Z`, `+07:00`) or Unix seconds.
pub fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    if let Ok(n) = s.parse::<i64>() {
        return Some(if n > 100_000_000_000 { n / 1000 } else { n });
    }
    time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339)
        .ok()
        .map(|t| t.unix_timestamp())
}

/// Parse a CSV in one of two shapes, told apart by the header:
///
/// * order records: `order_id,line,product,start,end,qty_good,qty_reject`
///   (`end` may be empty for a running order);
/// * the Voltrus MES production report (`/api/reports/production`):
///   `event_time, wo_code, part_code, part_name, operation_seq, station_code,
///   station_name, line_code, …, event, qty_good, qty_scrap, …`.
///
/// Returns the items and the errors per line (1-based, header is line 1).
pub fn parse_csv(text: &str) -> (Vec<CsvItem>, Vec<String>) {
    let text = text.trim_start_matches('\u{feff}');
    let mut lines = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty());
    let Some((_, header)) = lines.next() else {
        return (Vec::new(), vec!["the file is empty".into()]);
    };
    let cols: Vec<String> = split_csv(header)
        .into_iter()
        .map(|c| c.to_lowercase())
        .collect();
    let col = |n: &str| cols.iter().position(|c| c == n);
    let mut items = Vec::new();
    let mut errors = Vec::new();
    let mes = col("wo_code").is_some() && col("event").is_some() && col("event_time").is_some();
    if mes {
        let (t, wo, part, seq, station, line, ev, good, scrap) = (
            col("event_time").unwrap(),
            col("wo_code").unwrap(),
            col("part_code"),
            col("operation_seq"),
            col("station_code"),
            col("line_code"),
            col("event").unwrap(),
            col("qty_good"),
            col("qty_scrap"),
        );
        for (n, l) in lines {
            let f = split_csv(l);
            let get = |i: Option<usize>| i.and_then(|i| f.get(i)).cloned().unwrap_or_default();
            let Some(ts) = parse_time(&get(Some(t))) else {
                errors.push(format!("line {}: bad event_time", n + 1));
                continue;
            };
            let Some(kind) = EventKind::parse(&get(Some(ev))) else {
                errors.push(format!("line {}: unknown event '{}'", n + 1, get(Some(ev))));
                continue;
            };
            let station_code = get(station);
            let line_code = get(line);
            items.push(CsvItem {
                ext_id: get(Some(wo)),
                line: if line_code.is_empty() {
                    station_code.clone()
                } else {
                    line_code
                },
                product: get(part),
                key: format!(
                    "csv-mes:{}:{}:{}:{}",
                    get(Some(wo)),
                    station_code,
                    ts,
                    kind.as_str()
                ),
                event: OrderEvent {
                    kind,
                    ts,
                    station: station_code,
                    op_seq: get(seq).parse().ok(),
                    qty_good: get(good).parse().unwrap_or(0.0),
                    qty_reject: get(scrap).parse().unwrap_or(0.0),
                },
            });
        }
        return (items, errors);
    }
    let need = ["order_id", "line", "start"];
    for n in need {
        if col(n).is_none() {
            return (
                Vec::new(),
                vec![format!(
                    "missing column '{n}': expected order_id,line,product,start,end,qty_good,qty_reject or a Voltrus MES production report"
                )],
            );
        }
    }
    let (oid, line, product, start, end, good, reject) = (
        col("order_id").unwrap(),
        col("line").unwrap(),
        col("product"),
        col("start").unwrap(),
        col("end"),
        col("qty_good"),
        col("qty_reject"),
    );
    for (n, l) in lines {
        let f = split_csv(l);
        let get = |i: Option<usize>| i.and_then(|i| f.get(i)).cloned().unwrap_or_default();
        let ext = get(Some(oid));
        if ext.is_empty() {
            errors.push(format!("line {}: order_id is empty", n + 1));
            continue;
        }
        let Some(s) = parse_time(&get(Some(start))) else {
            errors.push(format!("line {}: bad start time", n + 1));
            continue;
        };
        let e_raw = get(end);
        let e = if e_raw.is_empty() {
            None
        } else {
            parse_time(&e_raw)
        };
        if !e_raw.is_empty() && e.is_none_or(|e| e <= s) {
            errors.push(format!("line {}: end must be a time after start", n + 1));
            continue;
        }
        let base = CsvItem {
            ext_id: ext.clone(),
            line: get(Some(line)),
            product: get(product),
            key: String::new(),
            event: OrderEvent {
                kind: EventKind::Start,
                ts: s,
                station: String::new(),
                op_seq: None,
                qty_good: 0.0,
                qty_reject: 0.0,
            },
        };
        items.push(CsvItem {
            key: format!("rec:{ext}:start"),
            ..base.clone()
        });
        if let Some(e) = e {
            let mut it = base.clone();
            it.key = format!("rec:{ext}:end");
            it.event.kind = EventKind::End;
            it.event.ts = e;
            items.push(it);
        }
        let mut q = base;
        q.key = format!("rec:{ext}:qty");
        q.event.kind = EventKind::SetQty;
        q.event.ts = e.unwrap_or(s);
        q.event.qty_good = get(good).parse().unwrap_or(0.0);
        q.event.qty_reject = get(reject).parse().unwrap_or(0.0);
        items.push(q);
    }
    (items, errors)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: EventKind, ts: i64, st: &str, seq: Option<i64>, g: f64, r: f64) -> OrderEvent {
        OrderEvent {
            kind,
            ts,
            station: st.into(),
            op_seq: seq,
            qty_good: g,
            qty_reject: r,
        }
    }

    #[test]
    fn pauses_split_segments_and_out_of_order_events_fold_the_same() {
        use EventKind::*;
        let mut e = vec![
            ev(Start, 100, "", None, 0.0, 0.0),
            ev(Pause, 200, "", None, 0.0, 0.0),
            ev(Resume, 300, "", None, 0.0, 0.0),
            ev(End, 500, "", None, 90.0, 10.0),
        ];
        let f = fold(&e);
        assert_eq!(f.segments, vec![(100, 200), (300, 500)]);
        assert_eq!(
            (f.start, f.end, f.qty_good, f.qty_reject),
            (Some(100), Some(500), 90.0, 10.0)
        );
        e.reverse();
        assert_eq!(fold(&e), f);
    }

    #[test]
    fn two_stations_overlap_into_one_segment_and_the_last_step_counts() {
        use EventKind::*;
        let e = vec![
            ev(Start, 0, "FILL", Some(10), 0.0, 0.0),
            ev(Start, 60, "CAP", Some(20), 0.0, 0.0),
            ev(End, 900, "FILL", Some(10), 1000.0, 5.0),
            ev(End, 960, "CAP", Some(20), 990.0, 4.0),
        ];
        let f = fold(&e);
        assert_eq!(f.segments, vec![(0, 960)]);
        assert_eq!((f.qty_good, f.qty_reject), (990.0, 4.0));
    }

    #[test]
    fn a_running_order_has_an_open_segment() {
        let f = fold(&[ev(EventKind::Start, 10, "", None, 0.0, 0.0)]);
        assert!(f.running());
        assert_eq!(f.segments_until(70), vec![(10, 70)]);
    }

    #[test]
    fn csv_records_and_mes_reports_parse() {
        let (items, errs) = parse_csv(
            "order_id,line,product,start,end,qty_good,qty_reject\n\
             WO-1,L2,Water 600ml,2026-11-02T08:00:00+07:00,2026-11-02T10:00:00+07:00,12000,40\n\
             WO-2,L2,,2026-11-02T10:00:00+07:00,,0,0\n\
             ,L2,,x,,,\n",
        );
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert_eq!(items.len(), 5);
        assert_eq!(items[2].event.kind, EventKind::SetQty);
        assert_eq!(items[2].event.qty_good, 12000.0);
        let (items, errs) = parse_csv(
            "\u{feff}event_time,wo_code,part_code,part_name,operation_seq,station_code,station_name,line_code,user_email,event,qty_good,qty_scrap,qty_rework,note\n\
             2026-11-02T01:00:00.000Z,WO-7,P1,\"Juice, 1L\",10,FIL-1,Filler,L2,a@b,started,0,0,0,\n\
             2026-11-02T03:00:00.000Z,WO-7,P1,\"Juice, 1L\",10,FIL-1,Filler,L2,a@b,completed,500,2,0,\"done\"\n",
        );
        assert!(errs.is_empty(), "{errs:?}");
        assert_eq!(items.len(), 2);
        assert_eq!(items[1].line, "L2");
        assert_eq!(items[1].event.qty_good, 500.0);
        let f = fold(&items.iter().map(|i| i.event.clone()).collect::<Vec<_>>());
        assert_eq!(f.segments, vec![(1_793_581_200, 1_793_588_400)]);
    }
}
