//! REST API of energy per work order, under `/api/v1/energy/orders`.
//!
//! Reads: any signed-in user. Operator entry on the HMI: the operator tier.
//! Configuration, the REST ingest API for other MES/ERP systems, CSV import
//! and the demo: the configuration tier (admin, demo, integration API keys).
//! The Voltrus MES webhook is public and authenticated by its signature.
//! Every endpoint needs an Integrator or Enterprise licence.

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use voltrus::api::{AppError, AppState, AuthUser};
use voltrus::storage::Storage;

use super::ingest::{self, EventKind, OrderEvent, Source};
use super::report::{self, MAX_RANGE_SECS};
use super::store::{self, WoLine, WoMeter};
use super::tou::TouTariff;
use super::{demo, mes, pdf};

type ApiResult = Result<Json<Value>, AppError>;

fn check_licence(state: &AppState) -> Result<(), AppError> {
    if crate::energy::licensed(state.tier()) {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "Energy per work order requires an Integrator or Enterprise licence. See https://voltrus.id/voltrus-scada",
        ))
    }
}

async fn db<T, F>(storage: &Storage, f: F) -> Result<T, AppError>
where
    T: Send + 'static,
    F: FnOnce(&rusqlite::Connection) -> anyhow::Result<T> + Send + 'static,
{
    Ok(storage.with_conn(move |c| f(c)).await?)
}

fn now() -> i64 {
    voltrus::timeutil::now_secs()
}

fn audit(state: &AppState, auth: &AuthUser, action: &str, resource: String, details: String) {
    state.audit_logger.log(voltrus::security::AuditEvent {
        action: action.to_string(),
        username: auth.username.clone(),
        resource,
        details: Some(details),
    });
}

// ── Setup ──

/// GET /api/v1/energy/orders/setup
pub async fn get_setup(State(state): State<AppState>) -> ApiResult {
    check_licence(&state)?;
    let demo_on = demo::active(&state.storage).await;
    let (lines, meters, tariffs, baselines, secret) = db(&state.storage, |c| {
        Ok((
            store::list_lines(c)?,
            store::list_meters(c)?,
            store::list_tariffs(c)?,
            store::baselines(c)?,
            store::get_config(c, mes::SECRET_KEY)?,
        ))
    })
    .await?;
    Ok(Json(json!({
        "lines": lines,
        "meters": meters,
        "tariffs": tariffs,
        "baselines": baselines,
        "presets": {
            "pln_i3": TouTariff::pln_i3(),
            "three_band": TouTariff::three_band_example(),
            "flat": TouTariff::flat("IDR", 1444.70),
        },
        "rules": ["runtime", "quantity", "fixed"],
        "mes": {
            "path": "/api/v1/energy/orders/ingest/voltrus-mes",
            "event": "production.event",
            "secret_set": secret.is_some(),
            "secret_hint": secret.map(|s| s.chars().rev().take(4).collect::<String>().chars().rev().collect::<String>()),
        },
        "demo": demo_on,
        "max_range_days": MAX_RANGE_SECS / 86_400,
    })))
}

/// POST /api/v1/energy/orders/tariffs, PUT /api/v1/energy/orders/tariffs/{id}
pub async fn save_tariff(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    id: Option<Path<i64>>,
    Json(mut t): Json<TouTariff>,
) -> ApiResult {
    check_licence(&state)?;
    t.id = id.map(|p| p.0).unwrap_or(0);
    t.validate().map_err(AppError::bad_request)?;
    let t2 = t.clone();
    let ts = now();
    let id = db(&state.storage, move |c| store::save_tariff(c, &t2, ts)).await?;
    audit(
        &state,
        &auth,
        "energy_wo_tariff_save",
        format!("energy_wo_tariff:{id}"),
        t.name.clone(),
    );
    t.id = id;
    Ok(Json(json!(t)))
}

pub async fn delete_tariff(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> ApiResult {
    check_licence(&state)?;
    let ok = db(&state.storage, move |c| store::delete_tariff(c, id)).await?;
    if !ok {
        return Err(AppError::not_found("tariff not found"));
    }
    audit(
        &state,
        &auth,
        "energy_wo_tariff_delete",
        format!("energy_wo_tariff:{id}"),
        String::new(),
    );
    Ok(Json(json!({ "deleted": id })))
}

pub async fn save_meter(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    id: Option<Path<i64>>,
    Json(mut m): Json<WoMeter>,
) -> ApiResult {
    check_licence(&state)?;
    m.id = id.map(|p| p.0).unwrap_or(0);
    m.validate().map_err(AppError::bad_request)?;
    let m2 = m.clone();
    let ts = now();
    m.id = db(&state.storage, move |c| store::save_meter(c, &m2, ts)).await?;
    audit(
        &state,
        &auth,
        "energy_wo_meter_save",
        format!("energy_wo_meter:{}", m.id),
        format!("{} {}/{}", m.name, m.device_id, m.kwh_metric),
    );
    Ok(Json(json!(m)))
}

pub async fn delete_meter(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> ApiResult {
    check_licence(&state)?;
    if !db(&state.storage, move |c| store::delete_meter(c, id)).await? {
        return Err(AppError::not_found("meter not found"));
    }
    audit(
        &state,
        &auth,
        "energy_wo_meter_delete",
        format!("energy_wo_meter:{id}"),
        String::new(),
    );
    Ok(Json(json!({ "deleted": id })))
}

pub async fn save_line(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    id: Option<Path<i64>>,
    Json(mut l): Json<WoLine>,
) -> ApiResult {
    check_licence(&state)?;
    l.id = id.map(|p| p.0).unwrap_or(0);
    l.validate().map_err(AppError::bad_request)?;
    let l2 = l.clone();
    let ts = now();
    let id = db(&state.storage, move |c| {
        let meters = store::list_meters(c)?;
        for m in &l2.meters {
            anyhow::ensure!(
                meters.iter().any(|x| x.id == m.meter_id),
                "meter {} does not exist",
                m.meter_id
            );
        }
        if let Some(t) = l2.tariff_id {
            anyhow::ensure!(
                store::get_tariff(c, t)?.is_some(),
                "tariff {t} does not exist"
            );
        }
        store::save_line(c, &l2, ts)
    })
    .await
    .map_err(|e| AppError::bad_request(format!("{}", e.0)))?;
    audit(
        &state,
        &auth,
        "energy_wo_line_save",
        format!("energy_wo_line:{id}"),
        l.name.clone(),
    );
    let line = db(&state.storage, move |c| store::get_line(c, id)).await?;
    Ok(Json(json!(line)))
}

pub async fn delete_line(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> ApiResult {
    check_licence(&state)?;
    if !db(&state.storage, move |c| store::delete_line(c, id)).await? {
        return Err(AppError::not_found("line not found"));
    }
    audit(
        &state,
        &auth,
        "energy_wo_line_delete",
        format!("energy_wo_line:{id}"),
        String::new(),
    );
    Ok(Json(json!({ "deleted": id })))
}

#[derive(Deserialize)]
pub struct BaselineInput {
    pub product: String,
    pub kwh_per_unit: Option<f64>,
}

pub async fn put_baseline(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Json(b): Json<BaselineInput>,
) -> ApiResult {
    check_licence(&state)?;
    if b.product.trim().is_empty() || b.product.len() > 200 {
        return Err(AppError::bad_request("product is required"));
    }
    if b.kwh_per_unit.is_some_and(|v| !(v.is_finite() && v > 0.0)) {
        return Err(AppError::bad_request("kwh_per_unit must be positive"));
    }
    let (p, v) = (b.product.clone(), b.kwh_per_unit);
    db(&state.storage, move |c| store::set_baseline(c, &p, v)).await?;
    audit(
        &state,
        &auth,
        "energy_wo_baseline",
        format!("product:{}", b.product),
        format!("{v:?}"),
    );
    Ok(Json(json!({ "product": b.product, "kwh_per_unit": v })))
}

#[derive(Deserialize)]
pub struct MesInput {
    /// The endpoint secret configured in the MES; `null` disconnects.
    pub secret: Option<String>,
}

pub async fn put_mes(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Json(m): Json<MesInput>,
) -> ApiResult {
    check_licence(&state)?;
    if let Some(s) = &m.secret
        && (s.len() < 16 || s.len() > 256)
    {
        return Err(AppError::bad_request(
            "the secret must be 16 to 256 characters",
        ));
    }
    let set = m.secret.is_some();
    db(&state.storage, move |c| {
        store::set_config(c, mes::SECRET_KEY, m.secret.as_deref())
    })
    .await?;
    audit(
        &state,
        &auth,
        "energy_wo_mes_secret",
        "energy_wo_config:mes".into(),
        if set { "set" } else { "cleared" }.into(),
    );
    Ok(Json(json!({ "secret_set": set })))
}

// ── Ingest ──

#[derive(Debug, Deserialize)]
pub struct EventInput {
    /// Order number in the source system.
    pub order_id: String,
    /// Line id, name or one of its codes.
    pub line: String,
    #[serde(default)]
    pub product: Option<String>,
    /// start, pause, resume, end, qty (adds), set_qty (absolute totals).
    pub event: String,
    /// RFC 3339 or Unix seconds; default now.
    #[serde(default)]
    pub ts: Option<Value>,
    #[serde(default)]
    pub station: Option<String>,
    #[serde(default)]
    pub op_seq: Option<i64>,
    #[serde(default)]
    pub qty_good: Option<f64>,
    #[serde(default)]
    pub qty_reject: Option<f64>,
    /// Stable id in the source system: a retry with the same id is ignored.
    #[serde(default)]
    pub event_id: Option<String>,
}

fn ts_of(v: &Option<Value>, now: i64) -> Result<i64, String> {
    match v {
        None | Some(Value::Null) => Ok(now),
        Some(Value::Number(n)) => n.as_i64().ok_or_else(|| "ts must be whole seconds".into()),
        Some(Value::String(s)) => ingest::parse_time(s).ok_or_else(|| format!("bad ts '{s}'")),
        _ => Err("ts must be RFC 3339 or Unix seconds".into()),
    }
}

fn check_qty(v: f64) -> Result<f64, String> {
    if v.is_finite() && (0.0..1e12).contains(&v) {
        Ok(v)
    } else {
        Err("quantities must be zero or positive".into())
    }
}

/// Validate and store one event; the per-item result for the response.
fn ingest_one(
    c: &rusqlite::Connection,
    e: &EventInput,
    source: Source,
    now: i64,
    seq: usize,
) -> anyhow::Result<Value> {
    let fail = |m: String| Ok(json!({ "ok": false, "error": m }));
    let Some(kind) = EventKind::parse(&e.event) else {
        return fail(format!("unknown event '{}'", e.event));
    };
    if e.order_id.trim().is_empty() || e.order_id.len() > 120 {
        return fail("order_id is required (at most 120 characters)".into());
    }
    let ts = match ts_of(&e.ts, now) {
        Ok(t) => t,
        Err(m) => return fail(m),
    };
    if ts > now + 300 {
        return fail("ts is in the future".into());
    }
    let (g, r) = match (
        check_qty(e.qty_good.unwrap_or(0.0)),
        check_qty(e.qty_reject.unwrap_or(0.0)),
    ) {
        (Ok(g), Ok(r)) => (g, r),
        (Err(m), _) | (_, Err(m)) => return fail(m),
    };
    let Some(line) = store::line_by_code(c, &e.line)? else {
        return fail(format!("no line is known as '{}'", e.line));
    };
    let key = match &e.event_id {
        Some(id) if !id.is_empty() && id.len() <= 200 => format!("{}:{id}", source.as_str()),
        Some(_) => return fail("event_id is too long".into()),
        None => format!(
            "{}:{}:{}:{}:{now}:{seq}",
            source.as_str(),
            e.order_id,
            kind.as_str(),
            ts
        ),
    };
    let ev = OrderEvent {
        kind,
        ts,
        station: e.station.clone().unwrap_or_default(),
        op_seq: e.op_seq,
        qty_good: g,
        qty_reject: r,
    };
    let res = store::ingest(
        c,
        line.id,
        e.order_id.trim(),
        e.product.as_deref(),
        source,
        &key,
        &ev,
        now,
    )?;
    Ok(json!({ "ok": true, "order": res.order_id, "line": line.id, "duplicate": !res.stored }))
}

#[derive(Deserialize)]
pub struct EventsBody {
    pub events: Vec<EventInput>,
}

/// POST /api/v1/energy/orders/events: events from any MES, ERP or script.
pub async fn post_events(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Json(body): Json<EventsBody>,
) -> ApiResult {
    check_licence(&state)?;
    if body.events.is_empty() || body.events.len() > 1000 {
        return Err(AppError::bad_request("send 1 to 1000 events"));
    }
    let n = body.events.len();
    let ts = now();
    let results = db(&state.storage, move |c| {
        body.events
            .iter()
            .enumerate()
            .map(|(i, e)| ingest_one(c, e, Source::Api, ts, i))
            .collect::<anyhow::Result<Vec<_>>>()
    })
    .await?;
    let ok = results.iter().filter(|r| r["ok"] == true).count();
    audit(
        &state,
        &auth,
        "energy_wo_events",
        "energy_wo_order".into(),
        format!("{ok} of {n} events stored"),
    );
    Ok(Json(
        json!({ "accepted": ok, "rejected": n - ok, "results": results }),
    ))
}

#[derive(Debug, Deserialize)]
pub struct RecordInput {
    pub order_id: String,
    pub line: String,
    #[serde(default)]
    pub product: Option<String>,
    pub start: Value,
    #[serde(default)]
    pub end: Option<Value>,
    #[serde(default)]
    pub qty_good: f64,
    #[serde(default)]
    pub qty_reject: f64,
}

#[derive(Deserialize)]
pub struct RecordsBody {
    pub records: Vec<RecordInput>,
}

fn record_events(r: &RecordInput, now: i64) -> Result<Vec<(String, OrderEvent)>, String> {
    let s = ts_of(&Some(r.start.clone()), now)?;
    let e = match &r.end {
        None | Some(Value::Null) => None,
        Some(v) => Some(ts_of(&Some(v.clone()), now)?),
    };
    if e.is_some_and(|e| e <= s) {
        return Err("end must be after start".into());
    }
    check_qty(r.qty_good)?;
    check_qty(r.qty_reject)?;
    let base = OrderEvent {
        kind: EventKind::Start,
        ts: s,
        station: String::new(),
        op_seq: None,
        qty_good: 0.0,
        qty_reject: 0.0,
    };
    let mut out = vec![(format!("rec:{}:start", r.order_id), base.clone())];
    if let Some(e) = e {
        out.push((
            format!("rec:{}:end", r.order_id),
            OrderEvent {
                kind: EventKind::End,
                ts: e,
                ..base.clone()
            },
        ));
    }
    out.push((
        format!("rec:{}:qty", r.order_id),
        OrderEvent {
            kind: EventKind::SetQty,
            ts: e.unwrap_or(s),
            qty_good: r.qty_good,
            qty_reject: r.qty_reject,
            ..base
        },
    ));
    Ok(out)
}

/// PUT /api/v1/energy/orders/records: whole orders (start, end, quantities).
/// Sending a record again replaces it.
pub async fn put_records(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Json(body): Json<RecordsBody>,
) -> ApiResult {
    check_licence(&state)?;
    if body.records.is_empty() || body.records.len() > 1000 {
        return Err(AppError::bad_request("send 1 to 1000 records"));
    }
    let n = body.records.len();
    let ts = now();
    let results = db(&state.storage, move |c| {
        let mut out = Vec::new();
        for r in &body.records {
            let res = (|| -> anyhow::Result<Value> {
                if r.order_id.trim().is_empty() || r.order_id.len() > 120 {
                    return Ok(json!({ "ok": false, "error": "order_id is required" }));
                }
                let evs = match record_events(r, ts) {
                    Ok(e) => e,
                    Err(m) => return Ok(json!({ "ok": false, "error": m })),
                };
                let Some(line) = store::line_by_code(c, &r.line)? else {
                    return Ok(json!({ "ok": false, "error": format!("no line is known as '{}'", r.line) }));
                };
                // A record without an end replaces an earlier end.
                if r.end.as_ref().is_none_or(|v| v.is_null())
                    && let Some(id) = c
                        .query_row(
                            "SELECT id FROM energy_wo_order WHERE line_id = ?1 AND ext_id = ?2",
                            rusqlite::params![line.id, r.order_id.trim()],
                            |x| x.get::<_, i64>(0),
                        )
                        .ok()
                {
                    c.execute(
                        "DELETE FROM energy_wo_event WHERE order_id = ?1 AND key = ?2",
                        rusqlite::params![id, format!("rec:{}:end", r.order_id)],
                    )?;
                }
                let mut oid = 0;
                for (key, ev) in &evs {
                    oid = store::ingest(c, line.id, r.order_id.trim(), r.product.as_deref(), Source::Api, key, ev, ts)?.order_id;
                }
                store::refold(c, oid, ts)?;
                Ok(json!({ "ok": true, "order": oid, "line": line.id }))
            })()?;
            out.push(res);
        }
        Ok(out)
    })
    .await?;
    let ok = results.iter().filter(|r| r["ok"] == true).count();
    audit(
        &state,
        &auth,
        "energy_wo_records",
        "energy_wo_order".into(),
        format!("{ok} of {n} records stored"),
    );
    Ok(Json(
        json!({ "accepted": ok, "rejected": n - ok, "results": results }),
    ))
}

/// POST /api/v1/energy/orders/import (text/csv body).
pub async fn import_csv(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    body: String,
) -> ApiResult {
    check_licence(&state)?;
    if body.len() > 20 * 1024 * 1024 {
        return Err(AppError::bad_request("the file is larger than 20 MB"));
    }
    let (items, mut errors) = ingest::parse_csv(&body);
    let ts = now();
    let (stored, dup, unknown) = db(&state.storage, move |c| {
        let mut stored = 0;
        let mut dup = 0;
        let mut unknown: Vec<String> = Vec::new();
        let mut touched = std::collections::BTreeSet::new();
        for it in &items {
            let Some(line) = store::line_by_code(c, &it.line)? else {
                if !unknown.contains(&it.line) {
                    unknown.push(it.line.clone());
                }
                continue;
            };
            let p = (!it.product.is_empty()).then_some(it.product.as_str());
            let r = store::ingest(
                c,
                line.id,
                &it.ext_id,
                p,
                Source::Csv,
                &it.key,
                &it.event,
                ts,
            )?;
            touched.insert(r.order_id);
            if r.stored { stored += 1 } else { dup += 1 }
        }
        for id in touched {
            store::refold(c, id, ts)?;
        }
        Ok((stored, dup, unknown))
    })
    .await?;
    for u in &unknown {
        errors.push(format!("no line is known as '{u}': its rows were skipped"));
    }
    audit(
        &state,
        &auth,
        "energy_wo_import",
        "energy_wo_order".into(),
        format!("{stored} events from CSV"),
    );
    Ok(Json(
        json!({ "stored": stored, "duplicates": dup, "errors": errors }),
    ))
}

/// POST /api/v1/energy/orders/ingest/voltrus-mes (public, signed).
pub async fn mes_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let refuse =
        |code: StatusCode, msg: &str| (code, Json(json!({ "error": msg }))).into_response();
    if !crate::energy::licensed(state.tier()) {
        return refuse(StatusCode::FORBIDDEN, "licence required");
    }
    if body.len() > 256 * 1024 {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "body too large");
    }
    let secret = match state
        .storage
        .with_conn(|c| store::get_config(c, mes::SECRET_KEY))
        .await
    {
        Ok(Some(s)) => s,
        Ok(None) => {
            return refuse(
                StatusCode::NOT_FOUND,
                "the Voltrus MES connection is not set up",
            );
        }
        Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "storage unavailable"),
    };
    let Some(sig) = headers
        .get("x-voltrus-signature-v2")
        .and_then(|v| v.to_str().ok())
    else {
        return refuse(StatusCode::UNAUTHORIZED, "missing X-Voltrus-Signature-V2");
    };
    let ts = now();
    if let Err(m) = mes::verify(&secret, sig, &body, ts) {
        tracing::warn!("Voltrus MES webhook refused: {m}");
        return refuse(StatusCode::UNAUTHORIZED, m);
    }
    let Ok(env) = serde_json::from_slice::<mes::Envelope>(&body) else {
        return refuse(StatusCode::BAD_REQUEST, "not a Voltrus MES event envelope");
    };
    // Other event types are acknowledged and ignored, so the MES does not retry them.
    if env.kind != "production.event" {
        return (StatusCode::ACCEPTED, Json(json!({ "ignored": env.kind }))).into_response();
    }
    let Ok(p) = serde_json::from_value::<mes::ProductionEvent>(env.payload) else {
        return refuse(StatusCode::BAD_REQUEST, "bad production.event payload");
    };
    let m = match mes::map(&p) {
        Ok(m) => m,
        Err(e) => return refuse(StatusCode::BAD_REQUEST, &e),
    };
    let res = state
        .storage
        .with_conn(move |c| {
            let mut line = None;
            for code in &m.line_codes {
                if let Some(l) = store::line_by_code(c, code)? {
                    line = Some(l);
                    break;
                }
            }
            let Some(line) = line else { return Ok(None) };
            let p = (!m.product.is_empty()).then_some(m.product.as_str());
            Ok(Some(store::ingest(
                c,
                line.id,
                &m.ext_id,
                p,
                Source::VoltrusMes,
                &m.key,
                &m.event,
                ts,
            )?))
        })
        .await;
    match res {
        Ok(Some(r)) => Json(
            json!({ "ok": true, "event": env.id, "order": r.order_id, "duplicate": !r.stored }),
        )
        .into_response(),
        Ok(None) => (
            StatusCode::ACCEPTED,
            Json(json!({ "ignored": "no line has this MES line or station code" })),
        )
            .into_response(),
        Err(e) => {
            tracing::warn!("Voltrus MES webhook: {e:#}");
            refuse(
                StatusCode::INTERNAL_SERVER_ERROR,
                "could not store the event",
            )
        }
    }
}

#[derive(Deserialize)]
pub struct HmiInput {
    /// start, pause, resume, end.
    pub action: String,
    /// The order to start (start only; others act on the running order).
    #[serde(default)]
    pub order_id: Option<String>,
    #[serde(default)]
    pub product: Option<String>,
    #[serde(default)]
    pub qty_good: Option<f64>,
    #[serde(default)]
    pub qty_reject: Option<f64>,
}

/// POST /api/v1/energy/orders/lines/{id}/hmi: operator entry.
pub async fn hmi(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Path(line_id): Path<i64>,
    Json(h): Json<HmiInput>,
) -> ApiResult {
    check_licence(&state)?;
    let kind = match h.action.as_str() {
        "start" => EventKind::Start,
        "pause" => EventKind::Pause,
        "resume" => EventKind::Resume,
        "end" => EventKind::End,
        _ => {
            return Err(AppError::bad_request(
                "action is start, pause, resume or end",
            ));
        }
    };
    let g = check_qty(h.qty_good.unwrap_or(0.0)).map_err(AppError::bad_request)?;
    let r = check_qty(h.qty_reject.unwrap_or(0.0)).map_err(AppError::bad_request)?;
    let ts = now();
    let user = auth.username.clone();
    let res = db(&state.storage, move |c| {
        anyhow::ensure!(store::get_line(c, line_id)?.is_some(), "line not found");
        let open = store::open_order_on(c, line_id)?;
        let ext = match kind {
            EventKind::Start => {
                let id = h.order_id.clone().unwrap_or_default();
                anyhow::ensure!(
                    !id.trim().is_empty() && id.len() <= 120,
                    "enter the order number"
                );
                if let Some(o) = &open
                    && o.ext_id != id.trim()
                {
                    anyhow::bail!(
                        "order {} is still running on this line: end it first",
                        o.ext_id
                    );
                }
                id.trim().to_string()
            }
            EventKind::Resume => match &h.order_id {
                Some(id) if !id.trim().is_empty() => id.trim().to_string(),
                _ => anyhow::bail!("enter the order number to resume"),
            },
            _ => match (&open, &h.order_id) {
                (Some(o), _) => o.ext_id.clone(),
                (None, Some(id)) if !id.trim().is_empty() => id.trim().to_string(),
                _ => anyhow::bail!("no order is running on this line"),
            },
        };
        let key = format!("hmi:{line_id}:{ext}:{}:{ts}", kind.as_str());
        let ev = OrderEvent {
            kind,
            ts,
            station: String::new(),
            op_seq: None,
            qty_good: g,
            qty_reject: r,
        };
        let res = store::ingest(
            c,
            line_id,
            &ext,
            h.product.as_deref(),
            Source::Hmi,
            &key,
            &ev,
            ts,
        )?;
        Ok((ext, store::get_order(c, res.order_id)?))
    })
    .await
    .map_err(|e| AppError::bad_request(format!("{}", e.0)))?;
    audit(
        &state,
        &auth,
        "energy_wo_hmi",
        format!("energy_wo_line:{line_id}"),
        format!("{} {} by {user}", h.action, res.0),
    );
    Ok(Json(json!(res.1)))
}

pub async fn delete_order(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Path(id): Path<i64>,
) -> ApiResult {
    check_licence(&state)?;
    if !db(&state.storage, move |c| store::delete_order(c, id)).await? {
        return Err(AppError::not_found("order not found"));
    }
    audit(
        &state,
        &auth,
        "energy_wo_order_delete",
        format!("energy_wo_order:{id}"),
        String::new(),
    );
    Ok(Json(json!({ "deleted": id })))
}

/// GET /api/v1/energy/orders/items/{id}/events
pub async fn order_events(State(state): State<AppState>, Path(id): Path<i64>) -> ApiResult {
    check_licence(&state)?;
    let (o, ev) = db(&state.storage, move |c| {
        Ok((store::get_order(c, id)?, store::order_events(c, id)?))
    })
    .await?;
    let Some(o) = o else {
        return Err(AppError::not_found("order not found"));
    };
    let ev: Vec<Value> = ev
        .into_iter()
        .map(|(key, source, e)| json!({ "key": key, "source": source, "event": e }))
        .collect();
    Ok(Json(json!({ "order": o, "events": ev })))
}

// ── Reports ──

#[derive(Deserialize)]
pub struct ReportQuery {
    pub from: Option<String>,
    pub to: Option<String>,
    pub line: Option<i64>,
}

fn range(q: &ReportQuery) -> Result<(i64, i64), AppError> {
    let n = now();
    let p = |s: &Option<String>| -> Result<Option<i64>, AppError> {
        s.as_ref()
            .filter(|s| !s.is_empty())
            .map(|s| {
                ingest::parse_time(s)
                    .ok_or_else(|| AppError::bad_request(format!("bad time '{s}'")))
            })
            .transpose()
    };
    let to = p(&q.to)?.unwrap_or(n);
    let from = p(&q.from)?.unwrap_or(to - 7 * 86_400);
    if to <= from {
        return Err(AppError::bad_request("to must be after from"));
    }
    if to - from > MAX_RANGE_SECS {
        return Err(AppError::bad_request("at most 31 days per report"));
    }
    Ok((from, to))
}

async fn compute(state: &AppState, q: &ReportQuery) -> Result<report::Report, AppError> {
    check_licence(state)?;
    let (from, to) = range(q)?;
    report::compute(&state.storage, from, to, q.line, now())
        .await
        .map_err(|e| AppError::bad_request(format!("{e:#}")))
}

/// GET /api/v1/energy/orders/report
pub async fn get_report(State(state): State<AppState>, Query(q): Query<ReportQuery>) -> ApiResult {
    Ok(Json(json!(compute(&state, &q).await?)))
}

fn file_name(r: &report::Report, ext: &str) -> String {
    let d = |t: i64| report::iso(Some(t)).get(..10).unwrap_or("").to_string();
    format!("energy-per-order_{}_{}.{ext}", d(r.from), d(r.to))
}

/// GET /api/v1/energy/orders/report.csv
pub async fn get_report_csv(
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Result<Response, AppError> {
    let r = compute(&state, &q).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", file_name(&r, "csv")),
            ),
        ],
        report::to_csv(&r),
    )
        .into_response())
}

/// GET /api/v1/energy/orders/report.pdf
pub async fn get_report_pdf(
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Result<Response, AppError> {
    let r = compute(&state, &q).await?;
    // Times in the first line's tariff time zone.
    let tz = db(&state.storage, |c| {
        let lines = store::list_lines(c)?;
        let t = lines
            .iter()
            .find_map(|l| l.tariff_id)
            .map(|t| store::get_tariff(c, t))
            .transpose()?
            .flatten();
        Ok(t.map(|t| t.timezone))
    })
    .await?
    .unwrap_or_else(|| "UTC".into());
    let offset = crate::energy::tariff::LocalClock::parse(&tz)
        .map(|c| c.offset_secs)
        .unwrap_or(0);
    let site = crate::compliance::export::site_title(&state).await;
    let bytes = pdf::render(&r, &site, offset, &tz);
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{}\"", file_name(&r, "pdf")),
            ),
        ],
        bytes,
    )
        .into_response())
}

// ── Demo ──

#[derive(Deserialize)]
pub struct DemoInput {
    #[serde(default = "yes")]
    pub on: bool,
}

fn yes() -> bool {
    true
}

/// POST /api/v1/energy/orders/demo: load (and keep extending) the demo
/// bottling plant, or stop extending it with `{"on": false}`.
pub async fn post_demo(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    Json(d): Json<DemoInput>,
) -> ApiResult {
    check_licence(&state)?;
    let samples = if d.on {
        demo::load(&state.storage, now()).await?
    } else {
        demo::stop(&state.storage).await?;
        0
    };
    audit(
        &state,
        &auth,
        "energy_wo_demo",
        "energy_wo_config:demo".into(),
        format!("on={} samples={samples}", d.on),
    );
    Ok(Json(json!({ "demo": d.on, "samples": samples })))
}
