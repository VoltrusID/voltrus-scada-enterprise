//! `POST /api/v1/import/intouch-screens`: convert an InTouch application's
//! windows (admin; Integrator or Enterprise licence).
//!
//! Multipart fields: `app` (a zip of the application folder), optional
//! `dbdump` (DB.CSV; default: the one in the zip, else tag names the database
//! has from an earlier tag import), optional `dde_cfg`, optional `options`
//! (JSON, [`super::Options`]), optional `apply` (`true`: import it) and
//! `include_yaml` (`true`: answer the project file too).
//!
//! Without `apply` nothing is written: the answer is the report and the
//! plan of a merge import (the dry run). With `apply` the same conversion is
//! imported like `POST /api/v1/project/import` (rollback snapshot, live
//! design sessions, audit). Scripts already in the project are never
//! replaced by stubs.

use axum::Json;
use axum::extract::{Extension, Multipart, State};
use serde_json::{Value, json};
use voltrus::api::{AppError, AppState, AuthUser, ImportError, ImportOptions, run_import};
use voltrus::project_yaml::{InvalidProject, Mode};

use super::{App, Options, convert};

/// Largest upload (a zipped application).
pub const MAX_UPLOAD: usize = 512 * 1024 * 1024;

pub async fn import_screens(
    State(state): State<AppState>,
    Extension(auth): Extension<AuthUser>,
    mut multipart: Multipart,
) -> Result<Json<Value>, AppError> {
    if !super::licensed(state.tier()) {
        return Err(AppError::forbidden(super::LICENCE_MESSAGE));
    }
    let mut zip = None;
    let mut dbdump = None;
    let mut dde = None;
    let mut opts = Options::default();
    let mut apply = false;
    let mut include_yaml = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| AppError::bad_request(format!("Multipart error: {e}")))?
    {
        let name = field.name().unwrap_or_default().to_string();
        let bytes = field
            .bytes()
            .await
            .map_err(|e| AppError::bad_request(format!("Failed to read '{name}': {e}")))?;
        let text = || voltrus::import_intouch::dbdump::decode_text(&bytes);
        match name.as_str() {
            "app" | "file" => zip = Some(bytes.to_vec()),
            "dbdump" if !bytes.is_empty() => dbdump = Some(text()),
            "dde_cfg" if !bytes.is_empty() => dde = Some(text()),
            "options" if !bytes.is_empty() => {
                opts = serde_json::from_slice(&bytes)
                    .map_err(|e| AppError::bad_request(format!("Invalid options: {e}")))?;
            }
            "apply" => apply = text().trim() == "true",
            "include_yaml" => include_yaml = text().trim() == "true",
            _ => {}
        }
    }
    let zip = zip.ok_or_else(|| {
        AppError::bad_request("No 'app' field: send a zip of the InTouch application folder as multipart field 'app'.")
    })?;

    let bad = |e: anyhow::Error| AppError::bad_request(format!("{e:#}"));
    let joined = |e: tokio::task::JoinError| AppError::bad_request(e.to_string());
    let app = tokio::task::spawn_blocking(move || -> anyhow::Result<App> {
        let mut app = App::read_zip(&zip)?;
        if dbdump.is_some() {
            app.dbdump = dbdump;
        }
        if dde.is_some() {
            app.dde_cfg = dde;
        }
        Ok(app)
    })
    .await
    .map_err(joined)?
    .map_err(bad)?;
    let (db_names, existing) = state
        .storage
        .with_conn(|c| Ok((super::names_from_db(c)?, super::script_names(c)?)))
        .await
        .map_err(AppError)?;
    let mut conversion = tokio::task::spawn_blocking(move || convert(&app, Some(db_names), &opts))
        .await
        .map_err(joined)?
        .map_err(bad)?;
    conversion.keep_existing_scripts(&existing);
    let yaml = conversion.yaml().map_err(AppError)?;

    let plan = if apply {
        run_import(
            &state,
            &auth,
            &yaml,
            Mode::Merge,
            false,
            ImportOptions::default(),
        )
        .await
        .map_err(|e| match &e {
            ImportError::Invalid(invalid) => {
                tags_missing(invalid).unwrap_or_else(|| AppError::bad_request(e.to_string()))
            }
            _ => AppError::bad_request(e.to_string()),
        })?
    } else {
        let doc = voltrus::project_yaml::parse_project_yaml(&yaml)
            .map_err(|e| AppError::bad_request(format!("{e:#}")))?;
        voltrus::project_yaml::plan_import(&state.storage, &doc, Mode::Merge)
            .await
            .map_err(
                |e| match e.chain().find_map(|c| c.downcast_ref::<InvalidProject>()) {
                    Some(invalid) => tags_missing(invalid)
                        .unwrap_or_else(|| AppError::bad_request(invalid.to_string())),
                    None => AppError(e),
                },
            )?
    };
    if apply {
        let t = &conversion.report.totals;
        state.audit_logger.log(voltrus::security::AuditEvent {
            action: "intouch_screens_import".to_string(),
            username: auth.username.clone(),
            resource: "project".to_string(),
            details: Some(format!(
                "windows={} objects={} mapped_pct={} placeholders={} scripts={}",
                t.windows, t.objects, t.mapped_pct, t.placeholders, t.script_stubs
            )),
        });
    }
    let mut out = json!({
        "applied": apply,
        "report": conversion.report.to_json(),
        "report_markdown": conversion.report.to_markdown(true),
        "plan": plan,
    });
    if include_yaml {
        out["project_yaml"] = json!(yaml);
    }
    Ok(Json(out))
}

/// The converted windows use tags the project does not have, which happens
/// when the windows are converted before the tag database is imported: a
/// 400 that says so, naming a few of the tags.
fn tags_missing(invalid: &InvalidProject) -> Option<AppError> {
    let mut refs: Vec<&str> = invalid
        .0
        .iter()
        .filter_map(|i| i.message.strip_prefix("unknown tag '")?.strip_suffix('\''))
        .collect();
    if refs.is_empty() {
        return None;
    }
    refs.sort_unstable();
    refs.dedup();
    let shown: Vec<&str> = refs.iter().take(5).copied().collect();
    let more = if refs.len() > shown.len() {
        format!(" and {} more", refs.len() - shown.len())
    } else {
        String::new()
    };
    Some(AppError::bad_request(format!(
        "The windows use {} tag(s) that are not in this project yet ({}{more}). \
         Import the InTouch tag database first (Menu > InTouch Import, with the same DB.CSV), \
         then convert the windows again.",
        refs.len(),
        shown.join(", ")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use voltrus::project_yaml::{Issue, Severity};

    fn issue(message: &str) -> Issue {
        Issue {
            severity: Severity::Error,
            at: "screens[line_1].scada.equipment[3].config.bindings.fill".into(),
            message: message.into(),
        }
    }

    #[test]
    fn windows_before_their_tags_say_to_import_the_tags_first() {
        let refs: Vec<String> = (1..=7)
            .map(|i| format!("unknown tag 'PLC_CIP/t{i}'"))
            .collect();
        let mut issues: Vec<Issue> = refs.iter().map(|m| issue(m)).collect();
        issues.push(issue("unknown tag 'PLC_CIP/t1'"));
        let err = tags_missing(&InvalidProject(issues)).expect("a 400");
        let text = format!("{:#}", err.0);
        assert!(text.contains("7 tag(s)"), "{text}");
        assert!(text.contains("PLC_CIP/t1, PLC_CIP/t2"), "{text}");
        assert!(text.contains("and 2 more"), "{text}");
        assert!(text.contains("Menu > InTouch Import"), "{text}");
        assert!(tags_missing(&InvalidProject(vec![issue("unknown script 's'")])).is_none());
    }
}
