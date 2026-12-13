use axum::Router;
use axum::routing::{delete, get, post, put};
use voltrus::api::AppState;
use voltrus::edition::ExtensionRoutes;

use crate::batch::handlers as batch;
use crate::energy::handlers as energy;
use crate::energy::orders::handlers as wo;
use crate::production::handlers as production;
use crate::{audit, branding, compliance, ha, hub, licensing, reports, sso, video};

pub(crate) fn routes(state: &AppState) -> ExtensionRoutes {
    reports::scheduler::set_live_smtp(state.smtp_config.clone());
    ExtensionRoutes {
        public: public(),
        protected: protected(),
        operate: operate(),
        operator: operator(),
        admin: admin(),
    }
}

fn public() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/auth/saml/metadata",
            get(sso::handlers::saml_metadata),
        )
        .route("/api/v1/auth/saml/login", get(sso::handlers::saml_login))
        .route("/api/v1/auth/saml/acs", post(sso::handlers::saml_acs))
        .route("/api/v1/auth/oidc/login", get(sso::handlers::oidc_login))
        .route(
            "/api/v1/auth/oidc/callback",
            get(sso::handlers::oidc_callback),
        )
        .route("/api/v1/auth/ldap/login", post(sso::handlers::ldap_login))
        .route(
            "/api/v1/settings/branding",
            get(branding::handlers::get_branding),
        )
        .route(
            "/api/v1/settings/branding/font",
            get(branding::handlers::get_font),
        )
        .route("/api/v1/ha/active", get(ha::ha_api::ha_active))
        // Energy per work order: the Voltrus MES webhook, signed with its secret.
        .route(
            "/api/v1/energy/orders/ingest/voltrus-mes",
            post(wo::mes_webhook),
        )
}

fn protected() -> Router<AppState> {
    Router::new()
        .route("/api/v1/ha/status", get(ha::ha_api::ha_status))
        // Any person with a local account signs for themselves (a read-only QA
        // reviewer too); the handler refuses API keys and checks the password.
        .route(
            "/api/v1/compliance/sign",
            post(compliance::handlers::create_electronic_signature),
        )
        .route(
            "/api/v1/compliance/signatures",
            get(compliance::handlers::list_electronic_signatures),
        )
        // Voltrus Energy: anyone signed in reads the shadow bill.
        .route("/api/v1/energy/defaults", get(energy::defaults))
        .route("/api/v1/energy/sites", get(energy::list_sites))
        .route("/api/v1/energy/sites/{id}", get(energy::get_site))
        .route("/api/v1/energy/sites/{id}/bill", get(energy::get_bill))
        .route("/api/v1/energy/sites/{id}/daily", get(energy::get_daily))
        .route(
            "/api/v1/energy/sites/{id}/reconcile",
            get(energy::list_reconciled),
        )
        .route("/api/v1/energy/meters/{id}/hours", get(energy::meter_hours))
        // Energy per work order: reports and setup, for anyone signed in.
        .route("/api/v1/energy/orders/setup", get(wo::get_setup))
        .route("/api/v1/energy/orders/report", get(wo::get_report))
        .route("/api/v1/energy/orders/report.csv", get(wo::get_report_csv))
        .route("/api/v1/energy/orders/report.pdf", get(wo::get_report_pdf))
        .route(
            "/api/v1/energy/orders/items/{id}/events",
            get(wo::order_events),
        )
        // Batch reports: anyone signed in reads them.
        .route("/api/v1/batch/units", get(batch::get_units))
        .route("/api/v1/batch/report", get(batch::get_report))
        .route("/api/v1/batch/report.csv", get(batch::get_report_csv))
        .route("/api/v1/batch/report.pdf", get(batch::get_report_pdf))
        .route("/api/v1/batch/record.pdf", get(batch::get_record_pdf))
        // Production (shift and daily) reports: anyone signed in reads them.
        .route("/api/v1/production/lines", get(production::get_lines))
        .route("/api/v1/production/report", get(production::get_report))
        .route(
            "/api/v1/production/report.csv",
            get(production::get_report_csv),
        )
        .route(
            "/api/v1/production/report.pdf",
            get(production::get_report_pdf),
        )
        .route(
            "/api/v1/production/shift.pdf",
            get(production::get_shift_pdf),
        )
}

/// Running the plant: the operator role and up. Watching a camera is part of
/// operating it; adding, changing or deleting cameras is configuration.
fn operate() -> Router<AppState> {
    Router::new()
        // Operators start, pause and end work orders on the HMI.
        .route("/api/v1/energy/orders/lines/{id}/hmi", post(wo::hmi))
        .route(
            "/api/v1/cameras/available",
            get(video::handlers::list_camera_names),
        )
        .route("/api/v1/cameras/{id}/live", get(video::handlers::live_view))
        .route(
            "/api/v1/cameras/{id}/snapshots/{snapshot_id}/file",
            get(video::handlers::snapshot_file),
        )
}

fn operator() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/settings/branding",
            put(branding::handlers::update_branding),
        )
        .route(
            "/api/v1/settings/branding/font",
            put(branding::handlers::put_font).delete(branding::handlers::delete_font),
        )
        .route(
            "/api/v1/cameras",
            get(video::handlers::list_cameras).post(video::handlers::create_camera),
        )
        .route(
            "/api/v1/cameras/{id}",
            put(video::handlers::update_camera).delete(video::handlers::delete_camera),
        )
        .route(
            "/api/v1/cameras/{id}/snapshot",
            post(video::handlers::trigger_snapshot),
        )
        .route(
            "/api/v1/cameras/{id}/snapshots",
            get(video::handlers::list_snapshots),
        )
        .route(
            "/api/v1/cameras/{id}/snapshots/{snapshot_id}",
            delete(video::handlers::delete_snapshot),
        )
        .route(
            "/api/v1/cameras/{id}/stream",
            get(video::handlers::get_stream_info),
        )
        .route(
            "/api/v1/hub/sites",
            get(hub::handlers::list_sites).post(hub::handlers::create_site),
        )
        .route(
            "/api/v1/hub/sites/{id}",
            put(hub::handlers::update_site).delete(hub::handlers::delete_site),
        )
        .route(
            "/api/v1/hub/sites/{id}/start",
            post(hub::handlers::start_site_connection),
        )
        .route(
            "/api/v1/hub/sites/{id}/stop",
            post(hub::handlers::stop_site_connection),
        )
        .route("/api/v1/hub/status", get(hub::handlers::get_hub_status))
        .route(
            "/api/v1/hub/sites/{id}/import-tags",
            post(hub::handlers::import_site_tags),
        )
        .route(
            "/api/v1/reports",
            get(reports::handlers::list_reports).post(reports::handlers::create_report),
        )
        .route(
            "/api/v1/reports/{id}",
            put(reports::handlers::update_report).delete(reports::handlers::delete_report),
        )
        .route(
            "/api/v1/reports/{id}/generate",
            post(reports::handlers::generate_report),
        )
        // Voltrus Energy configuration, PLN bill entry and recomputation.
        .route("/api/v1/energy/sites", post(energy::create_site))
        .route(
            "/api/v1/energy/sites/{id}",
            put(energy::update_site).delete(energy::delete_site),
        )
        .route(
            "/api/v1/energy/sites/{id}/tariffs",
            post(energy::upsert_tariff),
        )
        .route(
            "/api/v1/energy/tariffs/{id}",
            put(energy::update_tariff).delete(energy::delete_tariff),
        )
        .route(
            "/api/v1/energy/sites/{id}/meters",
            post(energy::create_meter),
        )
        .route(
            "/api/v1/energy/meters/{id}",
            put(energy::update_meter).delete(energy::delete_meter),
        )
        .route(
            "/api/v1/energy/sites/{id}/reconcile/{month}",
            put(energy::put_reconcile).delete(energy::delete_reconcile),
        )
        .route(
            "/api/v1/energy/sites/{id}/recompute",
            post(energy::recompute),
        )
        // Energy per work order: configuration, ingest API, CSV import, demo.
        .route("/api/v1/energy/orders/tariffs", post(wo::save_tariff))
        .route(
            "/api/v1/energy/orders/tariffs/{id}",
            put(wo::save_tariff).delete(wo::delete_tariff),
        )
        .route("/api/v1/energy/orders/meters", post(wo::save_meter))
        .route(
            "/api/v1/energy/orders/meters/{id}",
            put(wo::save_meter).delete(wo::delete_meter),
        )
        .route("/api/v1/energy/orders/lines", post(wo::save_line))
        .route(
            "/api/v1/energy/orders/lines/{id}",
            put(wo::save_line).delete(wo::delete_line),
        )
        .route("/api/v1/energy/orders/baselines", put(wo::put_baseline))
        .route("/api/v1/energy/orders/mes", put(wo::put_mes))
        .route("/api/v1/energy/orders/events", post(wo::post_events))
        .route("/api/v1/energy/orders/records", put(wo::put_records))
        .route("/api/v1/energy/orders/import", post(wo::import_csv))
        .route("/api/v1/energy/orders/items/{id}", delete(wo::delete_order))
        .route("/api/v1/energy/orders/demo", post(wo::post_demo))
}

fn admin() -> Router<AppState> {
    Router::new()
        // InTouch window conversion: a zipped application, preview or import.
        .route(
            "/api/v1/import/intouch-screens",
            post(crate::intouch_screens::handlers::import_screens).layer(
                axum::extract::DefaultBodyLimit::max(crate::intouch_screens::handlers::MAX_UPLOAD),
            ),
        )
        .route("/api/v1/ha/force-sync", post(ha::ha_api::force_sync))
        .route(
            "/api/v1/ha/force-failover",
            post(ha::ha_api::force_failover),
        )
        .route(
            "/api/v1/compliance/config",
            get(compliance::handlers::get_compliance_config)
                .put(compliance::handlers::update_compliance_config),
        )
        .route(
            "/api/v1/compliance/signatures/verify",
            get(compliance::handlers::verify_electronic_signatures),
        )
        .route(
            "/api/v1/compliance/signatures/export",
            get(compliance::handlers::export_electronic_signatures),
        )
        .route(
            "/api/v1/compliance/signatures/export.pdf",
            get(compliance::export::export_signatures_pdf),
        )
        .route(
            "/api/v1/compliance/audit/export.pdf",
            get(compliance::export::export_audit_pdf),
        )
        .route(
            "/api/v1/compliance/signer-names",
            get(compliance::export::list_signer_names),
        )
        .route(
            "/api/v1/compliance/signer-names/{username}",
            put(compliance::export::set_signer_name),
        )
        .route(
            "/api/v1/security/events",
            get(audit::handlers::list_security_events),
        )
        .route(
            "/api/v1/security/events/export",
            get(audit::handlers::export_security_csv),
        )
        .route(
            "/api/v1/security/thresholds",
            get(audit::handlers::get_security_thresholds)
                .put(audit::handlers::update_security_thresholds),
        )
        .route("/api/license/activate", post(licensing::routes::activate))
        .route("/api/license/request", post(licensing::routes::request))
        .route("/api/license/refresh", post(licensing::routes::refresh))
        .route(
            "/api/license/installation",
            get(licensing::routes::installation),
        )
}
