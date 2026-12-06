//! Voltrus MES connector: the MES webhook bus posts `production.event` (one
//! per shop-floor log row) to `POST /api/v1/energy/orders/ingest/voltrus-mes`.
//!
//! Requests are authenticated with the endpoint secret shared with the MES
//! (Setup → Webhooks there, the energy settings here): the
//! `X-Voltrus-Signature-V2: t=<unix>,v1=<hex HMAC-SHA256 of "<t>.<body>">`
//! header, at most [`TOLERANCE_SECS`] old. Retries are harmless: each event is
//! stored once by its `eventId`.

use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

use super::ingest::{EventKind, OrderEvent};

pub const TOLERANCE_SECS: i64 = 300;
pub const SECRET_KEY: &str = "mes_webhook_secret";

/// Check a V2 signature header against `body`.
pub fn verify(secret: &str, header: &str, body: &[u8], now: i64) -> Result<(), &'static str> {
    let mut t: Option<i64> = None;
    let mut sigs: Vec<&str> = Vec::new();
    for part in header.split(',') {
        match part.trim().split_once('=') {
            Some(("t", v)) => t = v.parse().ok(),
            Some(("v1", v)) => sigs.push(v),
            _ => {}
        }
    }
    let t = t.ok_or("signature header has no timestamp")?;
    if (now - t).abs() > TOLERANCE_SECS {
        return Err("signature timestamp is too old or in the future");
    }
    for s in sigs {
        let Ok(given) = hex::decode(s) else { continue };
        let mut mac =
            Hmac::<Sha256>::new_from_slice(secret.as_bytes()).map_err(|_| "bad secret")?;
        mac.update(t.to_string().as_bytes());
        mac.update(b".");
        mac.update(body);
        if mac.verify_slice(&given).is_ok() {
            return Ok(());
        }
    }
    Err("signature does not match")
}

/// Signature header for `body` (tests and the demo sender).
pub fn sign(secret: &str, body: &[u8], t: i64) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(t.to_string().as_bytes());
    mac.update(b".");
    mac.update(body);
    format!("t={t},v1={}", hex::encode(mac.finalize().into_bytes()))
}

#[derive(Debug, Deserialize)]
pub struct Envelope {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub payload: serde_json::Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProductionEvent {
    pub event_id: String,
    pub event: String,
    pub occurred_at: String,
    pub wo_code: String,
    #[serde(default)]
    pub part_code: Option<String>,
    #[serde(default)]
    pub part_name: Option<String>,
    #[serde(default)]
    pub operation_seq: Option<i64>,
    #[serde(default)]
    pub station_code: Option<String>,
    #[serde(default)]
    pub line_code: Option<String>,
    #[serde(default)]
    pub qty_good: f64,
    #[serde(default)]
    pub qty_scrap: f64,
}

/// A production event mapped to an order event: (line codes to try, order
/// number, product, key, event).
pub struct Mapped {
    pub line_codes: Vec<String>,
    pub ext_id: String,
    pub product: String,
    pub key: String,
    pub event: OrderEvent,
}

pub fn map(p: &ProductionEvent) -> Result<Mapped, String> {
    let kind = EventKind::parse(&p.event).ok_or_else(|| format!("unknown event '{}'", p.event))?;
    let ts = super::ingest::parse_time(&p.occurred_at).ok_or("bad occurredAt")?;
    if p.wo_code.trim().is_empty() {
        return Err("woCode is empty".into());
    }
    let station = p.station_code.clone().unwrap_or_default();
    let mut line_codes = Vec::new();
    if let Some(l) = p.line_code.as_ref().filter(|l| !l.is_empty()) {
        line_codes.push(l.clone());
    }
    if !station.is_empty() {
        line_codes.push(station.clone());
    }
    // The product as people say it: the part name, else its code.
    let product = p
        .part_name
        .clone()
        .filter(|n| !n.is_empty())
        .or_else(|| p.part_code.clone())
        .unwrap_or_default();
    Ok(Mapped {
        line_codes,
        ext_id: p.wo_code.trim().to_string(),
        product,
        key: format!("mes:{}", p.event_id),
        event: OrderEvent {
            kind,
            ts,
            station,
            op_seq: p.operation_seq,
            qty_good: p.qty_good,
            qty_reject: p.qty_scrap,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_verify_and_expire() {
        let body = br#"{"id":"e1"}"#;
        let h = sign("s3cret", body, 1000);
        assert!(verify("s3cret", &h, body, 1100).is_ok());
        assert!(verify("other", &h, body, 1100).is_err());
        assert!(verify("s3cret", &h, b"{}", 1100).is_err());
        assert!(verify("s3cret", &h, body, 1000 + TOLERANCE_SECS + 1).is_err());
        assert!(verify("s3cret", "v1=00", body, 1000).is_err());
    }

    #[test]
    fn production_event_maps_to_an_order_event() {
        let p: ProductionEvent = serde_json::from_value(serde_json::json!({
            "eventId": "7c1e", "event": "qty_reported", "occurredAt": "2026-09-26T08:15:00.000Z",
            "workOrderId": "018f", "woCode": "WO-2026-0042", "partCode": "AXLE-STD",
            "partName": "Axle, standard", "operationSeq": 10, "stationCode": "ST-1",
            "stationName": "Press 1", "lineCode": "L1", "qtyGood": 40, "qtyScrap": 2, "qtyRework": 0
        }))
        .unwrap();
        let m = map(&p).unwrap();
        assert_eq!(m.line_codes, vec!["L1", "ST-1"]);
        assert_eq!(m.key, "mes:7c1e");
        assert_eq!(m.event.kind, EventKind::Qty);
        assert_eq!((m.event.qty_good, m.event.qty_reject), (40.0, 2.0));
        assert_eq!(m.product, "Axle, standard");
    }
}
