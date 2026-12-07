use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use voltrus::license::{LicenseSite, LicenseStatus};
use voltrus::models::LicenseActivationRow;
use voltrus::storage::Storage;

use super::activation::{self, Binding, LicenseActivation};
use super::fingerprint::{self, Fingerprint};
use super::installation;

/// Days a lapsed monthly key keeps its add-on features, so a late renewal or an
/// offline site does not lose features the moment the period ends.
pub const GRACE_DAYS: i64 = 7;

/// Release date of this build, Unix seconds (`build.rs`: the release commit's time).
/// A lapsed key with a perpetual fallback keeps the add-on only on builds released
/// on or before its `fallback_until`.
pub fn build_released_at() -> i64 {
    env!("VOLTRUS_RELEASED_AT").parse().unwrap_or(i64::MAX)
}

fn iso_date(unix: i64) -> String {
    OffsetDateTime::from_unix_timestamp(unix)
        .map(|t| t.date().to_string())
        .unwrap_or_else(|_| unix.to_string())
}

/// Resolve the licence status from the stored activation. No activation is
/// `Unactivated`; nothing here ever blocks the core.
pub async fn resolve_license_status(storage: &Storage) -> LicenseStatus {
    match storage.get_license_activation().await {
        Ok(Some(row)) => {
            let installation = local_installation_id(storage).await;
            evaluate_row(
                &row,
                &fingerprint::collect_fingerprint(),
                installation.as_deref(),
                OffsetDateTime::now_utc(),
            )
        }
        Ok(None) => LicenseStatus::Unactivated {
            message: "No licence activated. The core runs without one; activate a key to unlock Integrator or Enterprise features.".to_string(),
        },
        Err(e) => {
            tracing::error!("Failed to read licence activation: {}", e);
            LicenseStatus::Corrupted {
                message: "Licence data is corrupted. Please reactivate.".to_string(),
            }
        }
    }
}

/// This installation's id (created on first use), or `None` when the database
/// cannot be written. An installation-bound licence never verifies without one.
pub async fn local_installation_id(storage: &Storage) -> Option<String> {
    match installation::installation_id(storage).await {
        Ok(id) => Some(id),
        Err(e) => {
            tracing::error!("Could not read the installation id: {e:#}");
            None
        }
    }
}

/// Judge a stored activation at `now` against what it is bound to: the current
/// machine fingerprint (hardware binding, and every activation issued before
/// installation binding existed) or this installation's id.
pub fn evaluate_row(
    row: &LicenseActivationRow,
    current_fp: &Fingerprint,
    installation_id: Option<&str>,
    now: OffsetDateTime,
) -> LicenseStatus {
    let activation = match activation::verify_activation_signature(&row.activation_blob) {
        Ok(a) => a,
        Err(e) => {
            tracing::error!("Licence signature verification failed: {}", e);
            return LicenseStatus::InvalidSignature {
                message: "Invalid activation file. Please reactivate.".to_string(),
            };
        }
    };
    evaluate_verified(&activation, row, current_fp, installation_id, now)
}

/// [`evaluate_row`] after the signature check: the binding, then expiry and grace.
/// `row` supplies the fingerprint stored at activation (hardware binding).
pub fn evaluate_verified(
    activation: &LicenseActivation,
    row: &LicenseActivationRow,
    current_fp: &Fingerprint,
    installation_id: Option<&str>,
    now: OffsetDateTime,
) -> LicenseStatus {
    match activation.binding() {
        Ok(Binding::Hardware) => {}
        Ok(Binding::Installation(signed_id)) => {
            if let Some(status) = installation_mismatch(&signed_id, installation_id) {
                return status;
            }
            return evaluate_activation(activation, now);
        }
        Err(e) => {
            tracing::error!("Licence binding not supported: {e:#}");
            return LicenseStatus::InvalidSignature {
                message: "This activation file uses a licence binding this version does not support. Please reactivate."
                    .to_string(),
            };
        }
    }

    let stored_fp = Fingerprint {
        hostname: row.fingerprint_hostname.clone(),
        cpu: row.fingerprint_cpu.clone(),
        disk_serial: row.fingerprint_disk_serial.clone(),
        mac: row.fingerprint_mac.clone(),
        machine_id: row.fingerprint_machine_id.clone(),
    };
    let score = current_fp.match_score(&stored_fp);
    if score < Fingerprint::MIN_MATCH {
        return LicenseStatus::InvalidFingerprint {
            score,
            required: Fingerprint::MIN_MATCH,
            message: format!(
                "Hardware fingerprint mismatch ({}/{}). This licence may have been moved. Please reactivate.",
                score,
                Fingerprint::MIN_MATCH
            ),
        };
    }

    evaluate_activation(activation, now)
}

/// An installation-bound licence verifies only when its signed installation id is
/// this installation's id. Returns the status to report when it is not.
pub fn installation_mismatch(signed_id: &str, local: Option<&str>) -> Option<LicenseStatus> {
    (local != Some(signed_id)).then(|| LicenseStatus::InvalidFingerprint {
        score: 0,
        required: 1,
        message: "Installation id mismatch. This licence is bound to another installation (a new or replaced database). Please reactivate.".to_string(),
    })
}

/// Apply expiry, grace and the perpetual fallback to a signature-checked activation,
/// for this build.
pub fn evaluate_activation(activation: &LicenseActivation, now: OffsetDateTime) -> LicenseStatus {
    evaluate_activation_for_build(activation, now, build_released_at())
}

/// [`evaluate_activation`] for a build released at `build_released_at` (Unix seconds).
///
/// A subscription key is valid to `expires_at` plus [`GRACE_DAYS`]. After that it
/// runs as Community, unless it carries a perpetual fallback (`fallback_until`, 12
/// paid months) and this build was released on or before it: then the add-on stays
/// on, without an expiry countdown. A newer build runs as Community and says which
/// versions the licence covers. Lifetime and legacy keys have no `expires_at` and
/// are never judged here.
pub fn evaluate_activation_for_build(
    activation: &LicenseActivation,
    now: OffsetDateTime,
    build_released_at: i64,
) -> LicenseStatus {
    let mut days_remaining = None;
    let mut grace = false;

    if let Some(expires_at) = activation.expires_at.as_deref() {
        let expiry = match OffsetDateTime::parse(expires_at, &Rfc3339) {
            Ok(t) => t,
            Err(_) => {
                return LicenseStatus::InvalidSignature {
                    message: "Activation has an invalid expiry date. Please reactivate."
                        .to_string(),
                };
            }
        };
        if now > expiry + time::Duration::days(GRACE_DAYS) {
            if let Some(until) = activation.fallback_until {
                if build_released_at > until {
                    return LicenseStatus::Expired {
                        expires_at: expires_at.to_string(),
                        message: format!(
                            "Your licence covers versions released up to {}; renew to use this version's add-on features. The core keeps running.",
                            iso_date(until)
                        ),
                    };
                }
                // Perpetual fallback: this build is covered for good, nothing counts down.
                return valid(activation, None, false);
            }
            return LicenseStatus::Expired {
                expires_at: expires_at.to_string(),
                message: "This licence has expired. Renew it to unlock Integrator or Enterprise features again; the core keeps running.".to_string(),
            };
        }
        grace = now > expiry;
        days_remaining = Some((expiry - now).whole_days().max(0));
    }

    valid(activation, days_remaining, grace)
}

fn valid(activation: &LicenseActivation, days_remaining: Option<i64>, grace: bool) -> LicenseStatus {
    LicenseStatus::Valid {
        license_key: activation.license_key.clone(),
        expires_at: activation.expires_at.clone(),
        days_remaining,
        tier: activation.tier.clone(),
        grace,
        legacy_white_label: is_legacy_white_label(activation.tier.as_deref()),
        site: license_site(activation),
        // Informational: a lapsed contract never changes the tier, the features or Core.
        support_until: activation.support_until,
    }
}

/// The site a per-site key was issued for. A key signed with a site id but no name
/// shows the id; a name without an id (never issued) is not a site.
fn license_site(activation: &LicenseActivation) -> Option<LicenseSite> {
    let id = activation.site_id.as_deref().filter(|id| !id.is_empty())?;
    let name = activation
        .site_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(id);
    Some(LicenseSite {
        id: id.to_string(),
        name: name.to_string(),
    })
}

/// Starter and Edge keys were sold with a logo swap. The open core now includes
/// everything else those tiers had, so they resolve to Community, but existing
/// holders keep the logo-only white-label (not the full theme editor).
fn is_legacy_white_label(tier: Option<&str>) -> bool {
    matches!(
        tier.map(|t| t.trim().to_lowercase()).as_deref(),
        Some("starter") | Some("edge")
    )
}
