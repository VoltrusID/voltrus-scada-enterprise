//! Work orders from PLC tags: an order number tag and a running bit per
//! line, read from the live tag cache every [`POLL_SECS`] seconds.
//!
//! * The order number changes (or goes to 0): the previous order ends.
//! * The running bit rises with an order number set: the order starts (or resumes).
//! * The running bit falls: the order pauses.
//! * Optional cumulative good/reject counters: the increase while an order is
//!   set is its quantity (sent with each pause and end, and every 5 minutes).
//!
//! Only Good-quality readings are used; a stale or bad tag leaves the state as
//! it is. The state is saved per line, so a restart continues the same order.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::ingest::{EventKind, OrderEvent, Source};
use super::store::{self, PlcBinding};

pub const POLL_SECS: u64 = 2;
const QTY_EVERY_SECS: i64 = 300;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PlcState {
    pub order: Option<String>,
    pub product: Option<String>,
    pub running: bool,
    pub started: bool,
    pub good_last: Option<f64>,
    pub reject_last: Option<f64>,
    pub qty_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub order: f64,
    pub running: bool,
    pub good: Option<f64>,
    pub reject: Option<f64>,
    pub product: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emit {
    pub ext_id: String,
    pub product: Option<String>,
    pub event: OrderEvent,
}

fn order_name(b: &PlcBinding, v: f64) -> Option<String> {
    if !v.is_finite() || v == 0.0 {
        return None;
    }
    let n = if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    };
    Some(format!("{}{n}", b.order_prefix))
}

fn product_name(b: &PlcBinding, v: Option<f64>) -> Option<String> {
    let v = v?;
    if !v.is_finite() {
        return None;
    }
    let k = if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    };
    Some(b.products.get(&k).cloned().unwrap_or(k))
}

fn delta(last: Option<f64>, now: Option<f64>) -> f64 {
    match (last, now) {
        // A counter that went down was reset: count from zero.
        (Some(l), Some(n)) if n >= l => n - l,
        (Some(_), Some(n)) => n.max(0.0),
        _ => 0.0,
    }
}

/// One poll: the new state and the events to store.
pub fn step(b: &PlcBinding, s: &PlcState, r: &Reading, ts: i64) -> (PlcState, Vec<Emit>) {
    let mut st = s.clone();
    let mut out = Vec::new();
    let order = order_name(b, r.order);
    let mut push = |st: &mut PlcState, kind: EventKind, with_qty: bool| {
        let Some(ext) = st.order.clone() else { return };
        let (g, j) = if with_qty {
            let g = delta(st.good_last, r.good);
            let j = delta(st.reject_last, r.reject);
            st.good_last = r.good.or(st.good_last);
            st.reject_last = r.reject.or(st.reject_last);
            st.qty_at = ts;
            (g, j)
        } else {
            (0.0, 0.0)
        };
        out.push(Emit {
            ext_id: ext,
            product: st.product.clone(),
            event: OrderEvent {
                kind,
                ts,
                station: String::new(),
                op_seq: None,
                qty_good: g,
                qty_reject: j,
            },
        });
    };
    if order != st.order {
        if st.order.is_some() {
            push(&mut st, EventKind::End, true);
        }
        st.order = order;
        st.product = product_name(b, r.product);
        st.running = false;
        st.started = false;
        st.good_last = r.good;
        st.reject_last = r.reject;
        st.qty_at = ts;
    }
    if st.order.is_some() {
        if r.running && !st.running {
            let kind = if st.started {
                EventKind::Resume
            } else {
                EventKind::Start
            };
            push(&mut st, kind, false);
            st.started = true;
            st.running = true;
        } else if !r.running && st.running {
            push(&mut st, EventKind::Pause, true);
            st.running = false;
        } else if st.running
            && ts - st.qty_at >= QTY_EVERY_SECS
            && (delta(st.good_last, r.good) > 0.0 || delta(st.reject_last, r.reject) > 0.0)
        {
            push(&mut st, EventKind::Qty, true);
        }
    }
    (st, out)
}

async fn reading(cache: &voltrus::cache::DeviceCache, b: &PlcBinding) -> Option<Reading> {
    let good = |m: &str| {
        let m = m.to_string();
        async move {
            let r = cache.get_reading(&b.device_id, &m).await?;
            (r.quality == voltrus::quality::Quality::Good && r.value.is_finite()).then_some(r.value)
        }
    };
    let order = good(&b.order_metric).await?;
    let running = good(&b.running_metric).await? > 0.5;
    let opt = |m: &Option<String>| m.clone();
    let g = match opt(&b.good_metric) {
        Some(m) => Some(good(&m).await?),
        None => None,
    };
    let j = match opt(&b.reject_metric) {
        Some(m) => Some(good(&m).await?),
        None => None,
    };
    let p = match opt(&b.product_metric) {
        Some(m) => good(&m).await,
        None => None,
    };
    Some(Reading {
        order,
        running,
        good: g,
        reject: j,
        product: p,
    })
}

/// Start the PLC watcher (active node, licensed, lines with a binding).
// The saved state is read with an await between the lookup and the insert.
#[allow(clippy::map_entry)]
pub fn spawn() {
    tokio::spawn(async move {
        let mut states: HashMap<i64, PlcState> = HashMap::new();
        loop {
            tokio::time::sleep(Duration::from_secs(POLL_SECS)).await;
            let Some(rt) = crate::try_rt() else { continue };
            if !voltrus::node_role::is_active() || !crate::energy::licensed(rt.tier()) {
                continue;
            }
            let lines = match rt.storage.with_conn(|c| store::list_lines(c)).await {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!("Energy per order: cannot read lines: {e:#}");
                    continue;
                }
            };
            for line in lines {
                let Some(b) = line.plc.clone() else {
                    states.remove(&line.id);
                    continue;
                };
                let Some(r) = reading(&rt.cache, &b).await else {
                    continue;
                };
                let lid = line.id;
                if !states.contains_key(&lid) {
                    let saved = rt
                        .storage
                        .with_conn(move |c| store::plc_state(c, lid))
                        .await
                        .ok()
                        .flatten()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_default();
                    states.insert(lid, saved);
                }
                let now = voltrus::timeutil::now_secs();
                let (next, emits) = step(&b, &states[&lid], &r, now);
                if next == states[&lid] && emits.is_empty() {
                    continue;
                }
                let json = serde_json::to_string(&next).unwrap_or_default();
                let res = rt
                    .storage
                    .with_conn(move |c| {
                        for e in &emits {
                            let key = format!("plc:{lid}:{}:{}", e.event.ts, e.event.kind.as_str());
                            store::ingest(
                                c,
                                lid,
                                &e.ext_id,
                                e.product.as_deref(),
                                Source::PlcTag,
                                &key,
                                &e.event,
                                now,
                            )?;
                        }
                        store::set_plc_state(c, lid, &json)?;
                        Ok(())
                    })
                    .await;
                match res {
                    Ok(()) => {
                        states.insert(lid, next);
                    }
                    Err(e) => tracing::warn!("Energy per order: PLC events of line {lid}: {e:#}"),
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding() -> PlcBinding {
        PlcBinding {
            device_id: "plc".into(),
            order_metric: "order".into(),
            running_metric: "run".into(),
            good_metric: Some("good".into()),
            reject_metric: None,
            order_prefix: "PLC-".into(),
            product_metric: Some("recipe".into()),
            products: [("3".to_string(), "Water 600ml".to_string())].into(),
        }
    }

    fn r(order: f64, running: bool, good: f64) -> Reading {
        Reading {
            order,
            running,
            good: Some(good),
            reject: None,
            product: Some(3.0),
        }
    }

    #[test]
    fn order_tag_and_running_bit_make_start_pause_resume_end() {
        let b = binding();
        let mut s = PlcState::default();
        let mut all = Vec::new();
        for (t, rd) in [
            (0, r(0.0, false, 100.0)),
            (10, r(4711.0, false, 100.0)),
            (20, r(4711.0, true, 100.0)),
            (100, r(4711.0, false, 150.0)),
            (120, r(4711.0, true, 150.0)),
            (200, r(4712.0, true, 180.0)),
        ] {
            let (n, e) = step(&b, &s, &rd, t);
            s = n;
            all.extend(e);
        }
        let kinds: Vec<_> = all
            .iter()
            .map(|e| (e.ext_id.as_str(), e.event.kind, e.event.ts))
            .collect();
        assert_eq!(
            kinds,
            vec![
                ("PLC-4711", EventKind::Start, 20),
                ("PLC-4711", EventKind::Pause, 100),
                ("PLC-4711", EventKind::Resume, 120),
                ("PLC-4711", EventKind::End, 200),
                ("PLC-4712", EventKind::Start, 200),
            ]
        );
        let good: f64 = all
            .iter()
            .filter(|e| e.ext_id == "PLC-4711")
            .map(|e| e.event.qty_good)
            .sum();
        assert_eq!(good, 80.0);
        assert_eq!(all[0].product.as_deref(), Some("Water 600ml"));
        let f = super::super::ingest::fold(
            &all.iter()
                .filter(|e| e.ext_id == "PLC-4711")
                .map(|e| e.event.clone())
                .collect::<Vec<_>>(),
        );
        assert_eq!(f.segments, vec![(20, 100), (120, 200)]);
    }
}
