//! REST API of the production reports. Anyone signed in reads them; the
//! licence is Integrator and up (like the batch reports).
//!
//! | Route | What |
//! |---|---|
//! | `GET /api/v1/production/lines` | the production lines found in the tag list |
//! | `GET /api/v1/production/report?date=&tz=` | JSON: every line's shifts and production day |
//! | `GET /api/v1/production/report.csv` | the same as CSV |
//! | `GET /api/v1/production/report.pdf` | the daily report as PDF (`line=` for one line's) |
//! | `GET /api/v1/production/shift.pdf?line=&shift=` | one shift's report as PDF |

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use voltrus::api::{AppError, AppState};

use super::defs::{self, Defs};
use super::report::{self, Report};
use crate::energy::tariff::LocalClock;

fn check_licence(state: &AppState) -> Result<(), AppError> {
    if crate::energy::licensed(state.tier()) {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "Production reports require an Integrator or Enterprise licence. See https://voltrus.id/voltrus-scada",
        ))
    }
}

fn now() -> i64 {
    voltrus::timeutil::now_secs()
}

async fn load(state: &AppState) -> Result<(Defs, Vec<crate::batch::defs::MeterDef>), AppError> {
    let sources = state.storage.list_data_sources(None).await?;
    Ok((
        defs::read(&sources),
        crate::batch::defs::read(&sources).meters,
    ))
}

#[derive(Debug, Default, Deserialize)]
pub struct DayQuery {
    /// Production day `YYYY-MM-DD` (default: the day running now in `tz`).
    pub date: Option<String>,
    /// `Asia/Jakarta`, `UTC`, `+07:00`, ... (default UTC).
    pub tz: Option<String>,
    /// Only this line (the refrigeration daily report); default every line.
    #[serde(default)]
    pub line: Option<String>,
}

/// Local midnight of the asked production day, the UTC offset and the time
/// zone's label. With no date, the production day that is running: before the
/// first shift starts, that is yesterday's.
pub fn day(q: &DayQuery, day_start_min: i64, now: i64) -> Result<(i64, i64, String), String> {
    let tz = q.tz.clone().unwrap_or_else(|| "UTC".into());
    let clock = LocalClock::parse(&tz)?;
    let date = match &q.date {
        Some(d) => {
            let fmt = time::macros::format_description!("[year]-[month]-[day]");
            time::Date::parse(d, &fmt).map_err(|_| format!("date '{d}' is not YYYY-MM-DD"))?
        }
        None => clock.date(now - day_start_min * 60),
    };
    Ok((clock.midnight(date), clock.offset_secs, tz))
}

async fn compute(state: &AppState, q: &DayQuery) -> Result<(Report, i64, String), AppError> {
    check_licence(state)?;
    let now = now();
    let (mut defs, meters) = load(state).await?;
    if let Some(line) = q.line.as_deref().filter(|l| !l.is_empty()) {
        defs.lines.retain(|l| l.line == line);
        if defs.lines.is_empty() {
            return Err(AppError::not_found(format!("No production line '{line}'")));
        }
    }
    let first = defs.lines.first().map_or(0, |l| l.day_start_min());
    let (midnight, offset, tz) = day(q, first, now).map_err(AppError::bad_request)?;
    let r = report::compute_day(&state.storage, &defs, &meters, midnight, now).await?;
    Ok((r, offset, tz))
}

/// GET /api/v1/production/lines
pub async fn get_lines(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    check_licence(&state)?;
    let (d, _) = load(&state).await?;
    Ok(Json(json!({"lines": d.lines, "warnings": d.warnings})))
}

/// GET /api/v1/production/report
pub async fn get_report(
    State(state): State<AppState>,
    Query(q): Query<DayQuery>,
) -> Result<Json<Value>, AppError> {
    let (r, offset, tz) = compute(&state, &q).await?;
    let mut v = serde_json::to_value(&r).map_err(anyhow::Error::from)?;
    v["tz"] = json!(tz);
    v["offset_secs"] = json!(offset);
    v["date"] = json!(report::local(r.from, offset).get(..10).unwrap_or_default());
    Ok(Json(v))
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

fn day_label(r: &Report, offset: i64) -> String {
    report::local(r.from, offset)
        .get(..10)
        .unwrap_or("day")
        .to_string()
}

/// GET /api/v1/production/report.csv
pub async fn get_report_csv(
    State(state): State<AppState>,
    Query(q): Query<DayQuery>,
) -> Result<Response, AppError> {
    let (r, offset, _) = compute(&state, &q).await?;
    Ok(attachment(
        format!("production-report-{}.csv", day_label(&r, offset)),
        "text/csv; charset=utf-8",
        report::csv(&r, offset).into_bytes(),
    ))
}

/// GET /api/v1/production/report.pdf
pub async fn get_report_pdf(
    State(state): State<AppState>,
    Query(q): Query<DayQuery>,
) -> Result<Response, AppError> {
    let (r, offset, tz) = compute(&state, &q).await?;
    let site = crate::compliance::export::site_title(&state).await;
    let slug = match (&q.line, r.lines.as_slice()) {
        (Some(_), [l]) => l
            .line
            .to_lowercase()
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-"),
        _ => "production".into(),
    };
    let title = match (&q.line, r.lines.as_slice()) {
        (Some(_), [l]) => Some(format!("{} daily report", l.line)),
        _ => None,
    };
    Ok(attachment(
        format!("{slug}-report-{}.pdf", day_label(&r, offset)),
        "application/pdf",
        super::pdf::render_day_titled(&r, &site, offset, &tz, title.as_deref()),
    ))
}

#[derive(Debug, Deserialize)]
pub struct ShiftQuery {
    pub line: String,
    /// The shift's position in the day, from 1.
    pub shift: usize,
    pub date: Option<String>,
    pub tz: Option<String>,
}

/// GET /api/v1/production/shift.pdf?line=...&shift=1
pub async fn get_shift_pdf(
    State(state): State<AppState>,
    Query(q): Query<ShiftQuery>,
) -> Result<Response, AppError> {
    let (r, offset, tz) = compute(
        &state,
        &DayQuery {
            date: q.date.clone(),
            tz: q.tz.clone(),
            line: None,
        },
    )
    .await?;
    let Some(line) = r.lines.iter().find(|l| l.line == q.line) else {
        return Err(AppError::not_found(format!(
            "No production line '{}'",
            q.line
        )));
    };
    let Some(p) = q.shift.checked_sub(1).and_then(|i| line.shifts.get(i)) else {
        return Err(AppError::not_found(format!(
            "{} has no shift {}",
            q.line, q.shift
        )));
    };
    let site = crate::compliance::export::site_title(&state).await;
    Ok(attachment(
        format!("shift-report-{}-{}.pdf", day_label(&r, offset), q.shift),
        "application/pdf",
        super::pdf::render_shift(line, p, &r, &site, offset, &tz),
    ))
}
