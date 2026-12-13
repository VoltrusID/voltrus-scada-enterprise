//! REST API of the batch reports. Anyone signed in reads them; the licence is
//! Integrator and up (like energy per order).
//!
//! | Route | What |
//! |---|---|
//! | `GET /api/v1/batch/units` | the batch units and daily meters found in the tag list |
//! | `GET /api/v1/batch/report` | JSON report of a day (`date`, `tz`) or a range (`from`, `to`); `kind` keeps one kind of unit |
//! | `GET /api/v1/batch/report.csv` | every batch of the range as CSV |
//! | `GET /api/v1/batch/report.pdf` | the daily report as PDF |
//! | `GET /api/v1/batch/record.pdf?unit=&start=` | the record of one batch as PDF |

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use voltrus::api::{AppError, AppState};

use super::defs::{self, Defs};
use super::report::{self, MAX_RANGE_SECS, Report};
use crate::energy::tariff::LocalClock;

fn check_licence(state: &AppState) -> Result<(), AppError> {
    if crate::energy::licensed(state.tier()) {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "Batch reports require an Integrator or Enterprise licence. See https://voltrus.id/voltrus-scada",
        ))
    }
}

fn now() -> i64 {
    voltrus::timeutil::now_secs()
}

async fn load_defs(state: &AppState) -> Result<Defs, AppError> {
    let sources = state.storage.list_data_sources(None).await?;
    Ok(defs::read(&sources))
}

#[derive(Debug, Default, Deserialize)]
pub struct ReportQuery {
    /// Local day `YYYY-MM-DD` (default: today in `tz`).
    pub date: Option<String>,
    /// `Asia/Jakarta`, `UTC`, `+07:00`, ... (default UTC).
    pub tz: Option<String>,
    /// Or a range in Unix seconds.
    pub from: Option<i64>,
    pub to: Option<i64>,
    /// Only the units of this kind (`cip`, `divert`): the daily CIP summary,
    /// the divert log. Without it the report has every unit and the meters.
    pub kind: Option<String>,
}

/// The range a query asks for, its UTC offset and the time zone's label.
pub fn range(q: &ReportQuery, now: i64) -> Result<(i64, i64, i64, String), String> {
    let tz = q.tz.clone().unwrap_or_else(|| "UTC".into());
    let clock = LocalClock::parse(&tz)?;
    if let (Some(from), Some(to)) = (q.from, q.to) {
        if to <= from {
            return Err("'to' must be after 'from'".into());
        }
        if to - from > MAX_RANGE_SECS {
            return Err("a report covers at most 31 days".into());
        }
        return Ok((from, to, clock.offset_secs, tz));
    }
    let date = match &q.date {
        Some(d) => {
            let fmt = time::macros::format_description!("[year]-[month]-[day]");
            time::Date::parse(d, &fmt).map_err(|_| format!("date '{d}' is not YYYY-MM-DD"))?
        }
        None => clock.date(now),
    };
    let from = clock.midnight(date);
    Ok((from, from + 86_400, clock.offset_secs, tz))
}

async fn compute(state: &AppState, q: &ReportQuery) -> Result<(Report, i64, String), AppError> {
    check_licence(state)?;
    let now = now();
    let (from, to, offset, tz) = range(q, now).map_err(AppError::bad_request)?;
    let mut defs = load_defs(state).await?;
    if let Some(kind) = q.kind.as_deref().filter(|k| !k.is_empty()) {
        defs.units.retain(|u| u.kind == kind);
        defs.meters.clear();
        if defs.units.is_empty() {
            return Err(AppError::not_found(format!(
                "No batch units of kind '{kind}'"
            )));
        }
    }
    let r = report::compute(&state.storage, &defs, from, to, now).await?;
    Ok((r, offset, tz))
}

/// GET /api/v1/batch/units
pub async fn get_units(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    check_licence(&state)?;
    let d = load_defs(&state).await?;
    Ok(Json(json!({
        "units": d.units,
        "meters": d.meters,
        "warnings": d.warnings,
    })))
}

/// GET /api/v1/batch/report
pub async fn get_report(
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Result<Json<Value>, AppError> {
    let (r, offset, tz) = compute(&state, &q).await?;
    let mut v = serde_json::to_value(&r).map_err(anyhow::Error::from)?;
    v["tz"] = json!(tz);
    v["offset_secs"] = json!(offset);
    Ok(Json(v))
}

fn file_name(r: &Report, offset: i64, ext: &str) -> String {
    let day = report::local(r.from, offset);
    let slug: String = r
        .title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!("{slug}-{}.{ext}", day.get(..10).unwrap_or("range"))
}

fn attachment(name: String, ctype: &str, body: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, ctype.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
        ],
        body,
    )
        .into_response()
}

/// GET /api/v1/batch/report.csv
pub async fn get_report_csv(
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Result<Response, AppError> {
    let (r, offset, _) = compute(&state, &q).await?;
    Ok(attachment(
        file_name(&r, offset, "csv"),
        "text/csv; charset=utf-8",
        report::csv(&r, offset).into_bytes(),
    ))
}

/// GET /api/v1/batch/report.pdf
pub async fn get_report_pdf(
    State(state): State<AppState>,
    Query(q): Query<ReportQuery>,
) -> Result<Response, AppError> {
    let (r, offset, tz) = compute(&state, &q).await?;
    let site = crate::compliance::export::site_title(&state).await;
    Ok(attachment(
        file_name(&r, offset, "pdf"),
        "application/pdf",
        super::pdf::render_report(&r, &site, offset, &tz),
    ))
}

#[derive(Debug, Deserialize)]
pub struct RecordQuery {
    pub unit: String,
    /// The batch's start (Unix seconds), as the report lists it.
    pub start: i64,
    pub tz: Option<String>,
}

/// GET /api/v1/batch/record.pdf?unit=CR-101&start=...
pub async fn get_record_pdf(
    State(state): State<AppState>,
    Query(q): Query<RecordQuery>,
) -> Result<Response, AppError> {
    check_licence(&state)?;
    let tz = q.tz.clone().unwrap_or_else(|| "UTC".into());
    let offset = LocalClock::parse(&tz)
        .map_err(AppError::bad_request)?
        .offset_secs;
    let defs = load_defs(&state).await?;
    let Some(unit) = defs.units.iter().find(|u| u.unit == q.unit) else {
        return Err(AppError::not_found(format!("No batch unit '{}'", q.unit)));
    };
    let now = now();
    let steps = report::read(
        &state.storage,
        &unit.step,
        q.start - report::LOOKBACK_SECS,
        now,
    )
    .await?;
    let Some(w) = report::windows(&steps, unit.start_step)
        .into_iter()
        .find(|w| w.start == q.start)
    else {
        return Err(AppError::not_found(format!(
            "No batch of {} starts at {}",
            q.unit, q.start
        )));
    };
    let row = report::batch_row(&state.storage, unit, &steps, w, now).await?;
    let unit_report = report::UnitReport {
        unit: unit.unit.clone(),
        kind: unit.kind.clone(),
        title: unit.title.clone(),
        report_title: unit.report_title.clone(),
        batches: vec![],
        running: None,
        summary: report::UnitSummary {
            batches: 0,
            passed: 0,
            failed: 0,
            avg_cycle_secs: None,
            avg_step_secs: vec![],
            values: vec![],
        },
    };
    let site = crate::compliance::export::site_title(&state).await;
    let number = row.number.map_or("x".into(), |n| format!("{n:.0}"));
    let noun = unit.title.to_lowercase().replace(' ', "-");
    Ok(attachment(
        format!("{noun}-{}-{number}.pdf", unit.unit),
        "application/pdf",
        super::pdf::render_batch(&unit_report, &row, &site, offset, &tz),
    ))
}
