//! Licence activation, verification and renewal for the official build.
//!
//! A licence is an Ed25519-signed activation file bound to this machine's
//! fingerprint (the default) or, when issued so, to this installation's id
//! (`installation`, for containers and pods). Verification is fully offline. Only a valid licence unlocks
//! add-on features; any other state runs as Community and never blocks the core.

pub mod activation;
pub mod cli;
pub mod fingerprint;
pub mod installation;
pub mod online;
pub mod pair;
pub mod request;
pub mod routes;
pub mod verification;

#[cfg(test)]
mod tests;

pub use verification::{GRACE_DAYS, resolve_license_status};

/// The licence a command-line tool of the add-on checks (window conversion).
/// The stored activation, as the server resolves it, except on the developer
/// test node (`ha-test-node` feature), whose stub licence the server uses too.
pub async fn resolve_cli_license(
    storage: &voltrus::storage::Storage,
) -> voltrus::license::LicenseStatus {
    #[cfg(feature = "ha-test-node")]
    if let Some(status) = TEST_CLI_LICENSE.get() {
        return status.clone();
    }
    resolve_license_status(storage).await
}

#[cfg(feature = "ha-test-node")]
static TEST_CLI_LICENSE: std::sync::OnceLock<voltrus::license::LicenseStatus> =
    std::sync::OnceLock::new();

/// Developer test node only: the licence [`resolve_cli_license`] answers.
#[cfg(feature = "ha-test-node")]
pub fn set_test_cli_license(status: voltrus::license::LicenseStatus) {
    let _ = TEST_CLI_LICENSE.set(status);
}
