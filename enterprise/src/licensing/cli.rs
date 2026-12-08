use base64::Engine;
use voltrus::license::LicenseStatus;
use voltrus::storage::Storage;

use super::{installation, online, request, verification};

pub const HELP: &str = "\
LICENCE:
    voltrus --license-status [CONFIG]  Print licence status as JSON
    voltrus --generate-request <KEY> [CONFIG] [--site <NAME>]
                                       Write license-request.bin for offline activation
    voltrus --import-activation <FILE> [CONFIG]
                                       Import a signed license-activation.bin
    voltrus --online-activate <KEY> [CONFIG] [--site <NAME>]
                                       Activate directly via the internet
    voltrus --installation-id [CONFIG] Print this installation's id
    voltrus --reset-installation-id [CONFIG]
                                       Give a copied database its own installation id

    --site names the site a per-site key is issued for. It only applies to a key
    that has no site yet; rename a site later on the console.

    A key issued with installation binding (containers, Kubernetes) is bound to
    the installation id stored in the database, not to the hardware. Requests
    carry the id, so --generate-request needs the CONFIG of the installation.
";

/// Handle the licence subcommands. Returns true when one was handled.
pub async fn handle(args: &[String]) -> bool {
    let (args, site) = take_site(args);
    match args.get(1).map(String::as_str) {
        Some("--generate-request") => generate_request(&args, site.as_deref()).await,
        Some("--import-activation") => import_activation(&args).await,
        Some("--online-activate") => online_activate(&args, site.as_deref()).await,
        Some("--license-status") => license_status(&args).await,
        Some("--installation-id") => show_installation_id(&args).await,
        Some("--reset-installation-id") => reset_installation_id(&args).await,
        _ => false,
    }
}

/// Split `--site <NAME>` out of the arguments so the positional ones keep their place.
fn take_site(args: &[String]) -> (Vec<String>, Option<String>) {
    let mut rest = Vec::with_capacity(args.len());
    let mut site = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--site" {
            match iter.next() {
                Some(name) => site = Some(name.clone()),
                None => {
                    eprintln!("--site needs a name");
                    std::process::exit(1);
                }
            }
        } else {
            rest.push(arg.clone());
        }
    }
    (rest, site)
}

fn open_storage(config_path: &str) -> Storage {
    let app_config = voltrus::config::load_config(config_path).unwrap_or_else(|e| {
        eprintln!("Config error: {e}");
        std::process::exit(1);
    });
    Storage::new_with_key(&app_config.db_path, app_config.db_encryption_key.as_deref())
        .unwrap_or_else(|e| {
            eprintln!("DB error: {e}");
            std::process::exit(1);
        })
}

/// The installation id for a request. `--generate-request` used to take no CONFIG:
/// without one it reads `config.yaml` when that exists and otherwise writes a request
/// without an id (enough for a hardware-bound key).
async fn request_installation_id(config: Option<&str>) -> Option<String> {
    let path = match config {
        Some(path) => path,
        None if std::path::Path::new("config.yaml").exists() => "config.yaml",
        None => {
            eprintln!(
                "No CONFIG given and no config.yaml here: the request carries no installation id (a key issued with installation binding needs one)."
            );
            return None;
        }
    };
    let storage = open_storage(path);
    match installation::installation_id(&storage).await {
        Ok(id) => Some(id),
        Err(e) => {
            eprintln!("Could not read the installation id: {e:#}");
            std::process::exit(1);
        }
    }
}

async fn generate_request(args: &[String], site: Option<&str>) -> bool {
    if args.len() < 3 {
        eprintln!(
            "Usage: {} --generate-request <LICENSE_KEY> [CONFIG_PATH] [--site <NAME>]",
            args[0]
        );
        std::process::exit(1);
    }
    let installation_id = request_installation_id(args.get(3).map(String::as_str)).await;
    match request::generate_request(&args[2], site, installation_id.as_deref()) {
        Ok(path) => {
            println!("License request written to: {}", path);
            println!(
                "Upload it at {} from any computer with internet access, then run: voltrus --import-activation license-activation.bin",
                request::ACTIVATION_UPLOAD_PAGE
            );
            true
        }
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

async fn import_activation(args: &[String]) -> bool {
    if args.len() < 3 {
        eprintln!(
            "Usage: {} --import-activation <PATH> [CONFIG_PATH]",
            args[0]
        );
        std::process::exit(1);
    }
    let storage = open_storage(args.get(3).map(String::as_str).unwrap_or("config.yaml"));
    let blob = std::fs::read(&args[2]).unwrap_or_else(|e| {
        eprintln!("Read error: {e}");
        std::process::exit(1);
    });
    store(&storage, blob).await
}

async fn online_activate(args: &[String], site: Option<&str>) -> bool {
    if args.len() < 3 {
        eprintln!(
            "Usage: {} --online-activate <LICENSE_KEY> [CONFIG_PATH] [--site <NAME>]",
            args[0]
        );
        std::process::exit(1);
    }
    let storage = open_storage(args.get(3).map(String::as_str).unwrap_or("config.yaml"));
    let installation_id = verification::local_installation_id(&storage).await;
    eprintln!("Contacting activation server...");
    let blob = online::fetch_activation(&args[2], site, installation_id.as_deref())
        .await
        .unwrap_or_else(|e| {
            eprintln!("{e:#}");
            std::process::exit(1);
        });
    store(&storage, blob).await
}

async fn store(storage: &Storage, blob: Vec<u8>) -> bool {
    match online::store_activation(storage, blob).await {
        Ok(activation) => {
            println!("License activated successfully: {}", activation.license_key);
            if let Some(name) = activation.site_name.as_deref() {
                println!("Site: {name}");
            }
            if let Some(until) = activation.support_until {
                println!("Support until (Unix seconds): {until}");
            }
            true
        }
        Err(e) => {
            eprintln!("Activation error: {e:#}");
            std::process::exit(1);
        }
    }
}

async fn license_status(args: &[String]) -> bool {
    let storage = open_storage(args.get(2).map(String::as_str).unwrap_or("config.yaml"));
    let status = verification::resolve_license_status(&storage).await;
    let mut json_status = serde_json::to_value(&status).unwrap_or_default();
    json_status["support"] = serde_json::json!(status.support());
    match serde_json::to_string_pretty(&json_status) {
        Ok(json) => {
            println!("{}", json);
            std::process::exit(if matches!(status, LicenseStatus::Valid { .. }) {
                0
            } else {
                1
            });
        }
        Err(e) => {
            eprintln!("Serialize error: {e}");
            std::process::exit(1);
        }
    }
}

async fn show_installation_id(args: &[String]) -> bool {
    let storage = open_storage(args.get(2).map(String::as_str).unwrap_or("config.yaml"));
    match installation::installation_id(&storage).await {
        Ok(id) => {
            println!("{id}");
            true
        }
        Err(e) => {
            eprintln!("Could not read the installation id: {e:#}");
            std::process::exit(1);
        }
    }
}

/// For a database copied to a second installation (a test system made from a
/// production backup): the copy gets its own id, so it no longer runs with the
/// original's installation-bound licence. Not needed after a restore that replaces
/// the original (disaster recovery): the restored id keeps the licence valid.
async fn reset_installation_id(args: &[String]) -> bool {
    let storage = open_storage(args.get(2).map(String::as_str).unwrap_or("config.yaml"));
    match storage.with_conn(|c| installation::reset(c)).await {
        Ok(id) => {
            println!("{id}");
            eprintln!(
                "New installation id. A licence bound to the previous id no longer verifies here: activate a licence for this installation."
            );
            true
        }
        Err(e) => {
            eprintln!("Could not reset the installation id: {e:#}");
            std::process::exit(1);
        }
    }
}

/// Decode a base64 activation file from the HTTP API.
pub fn decode_activation_b64(b64: &str) -> anyhow::Result<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode(b64.trim())?)
}
