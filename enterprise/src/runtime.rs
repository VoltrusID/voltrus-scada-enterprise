use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};

use voltrus::cache::DeviceCache;
use voltrus::edition::StartContext;
use voltrus::license::{LicenseStatus, LicenseTier};
use voltrus::models::AppConfig;
use voltrus::notification::email::EmailNotifier;
use voltrus::poller_manager::PollerManager;
use voltrus::storage::Storage;
use voltrus::ws_manager::WsManager;

use crate::ha::HaState;
use crate::hub::HubManager;
use crate::mobile::RelayConnector;
use crate::sso::SsoRuntime;
use crate::sso::oidc::{JwksManager, OidcConfig};
use crate::video::StreamProxy;
use crate::{licensing, reports};

/// State shared by the add-on's handlers and background tasks.
///
/// Created once in [`start`] and read through [`rt`]. A process-wide value keeps
/// handlers simple: they take the core `AppState` and read add-on state here.
pub struct Runtime {
    pub config: AppConfig,
    pub storage: Storage,
    pub cache: DeviceCache,
    pub ws_manager: Arc<WsManager>,
    pub poller_manager: PollerManager,
    pub license_status: Arc<RwLock<LicenseStatus>>,
    pub email_notifier: Option<EmailNotifier>,
    pub hub: HubManager,
    pub stream_proxy: Arc<StreamProxy>,
    pub ha_state: HaState,
    pub oidc: OidcConfig,
    pub jwks: JwksManager,
    pub sso: SsoRuntime,
    /// The push relay connection (phone app pushes and remote access).
    pub mobile: Arc<RelayConnector>,
    hub_started: AtomicBool,
    scheduler_started: AtomicBool,
    ha_started: AtomicBool,
    video_started: AtomicBool,
    energy_started: AtomicBool,
}

static RUNTIME: OnceLock<Runtime> = OnceLock::new();

/// The add-on runtime, or `None` before the extension started.
pub fn try_rt() -> Option<&'static Runtime> {
    RUNTIME.get()
}

/// The add-on runtime. Panics if called before the extension started.
pub fn rt() -> &'static Runtime {
    RUNTIME.get().expect("enterprise runtime is not started")
}

impl Runtime {
    /// Tier currently unlocked by the licence (live, follows activation and renewal).
    pub fn tier(&self) -> LicenseTier {
        self.license_status
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .tier()
    }

    /// Start the add-on services the current tier allows. Safe to call again after
    /// an activation or renewal: each service starts at most once.
    pub async fn apply_license_effects(&self) {
        let tier = self.tier();

        if tier.multi_site()
            && voltrus::node_role::is_active()
            && !self.hub_started.swap(true, Ordering::SeqCst)
        {
            match self.storage.get_enabled_hub_sites().await {
                Ok(sites) => {
                    for site in &sites {
                        self.hub
                            .start_site(site.clone(), self.cache.clone(), self.storage.clone())
                            .await;
                        tracing::info!(
                            "Started hub connector for site '{}' (id={})",
                            site.name,
                            site.id
                        );
                    }
                    if !sites.is_empty() {
                        tracing::info!("Started {} hub site connector(s)", sites.len());
                    }
                }
                Err(e) => tracing::warn!("Failed to load hub sites: {}", e),
            }
        }

        // The scheduler always runs with the licence: reports are saved to disk
        // and mailed once SMTP is set, even if that happens after start.
        if tier.pdf_reporting() && !self.scheduler_started.swap(true, Ordering::SeqCst) {
            reports::scheduler::start_report_scheduler(
                self.storage.clone(),
                self.config.db_path.clone(),
                self.config.smtp.clone(),
            );
        }

        // The energy job checks the node role and the licence on every run.
        if crate::energy::licensed(tier) && !self.energy_started.swap(true, Ordering::SeqCst) {
            crate::energy::job::spawn();
            crate::energy::orders::spawn();
        }

        if tier.rtsp_video() && !self.video_started.swap(true, Ordering::SeqCst) {
            crate::video::watcher::start(self.storage.clone(), self.stream_proxy.clone());
        }

        // The node exists only when the boot decided it may join the pair: licensed,
        // or a standby waiting for its partner's licence (licensing::pair).
        if self.ha_state.is_enabled() && !self.ha_started.swap(true, Ordering::SeqCst) {
            self.ha_state.start();
            tracing::info!(
                "HA enabled, node_id={}, role={}",
                self.config.ha.node_id,
                self.config.ha.role
            );
        }

        // Connects when the tier includes `mobile_push` and this node is active.
        self.mobile.wake();
    }

    /// Stop the services only the active node of a pair runs. They start again
    /// through [`Runtime::apply_license_effects`] when the node takes over.
    pub async fn pause_active_services(&self) {
        self.hub.stop_all().await;
        self.hub_started.store(false, Ordering::SeqCst);
        // The relay connection follows the node role.
        self.mobile.wake();
    }
}

pub(crate) async fn start(ctx: StartContext) {
    voltrus::edition::register_chat_sender(Arc::new(crate::chat::ChatChannels::default()));
    voltrus::edition::register_hosted_ai(Arc::new(crate::ai::VoltrusAi));
    let mobile = Arc::new(RelayConnector::new(
        &RelayConnector::relay_url_from_env(),
        ctx.storage.clone(),
        ctx.license_status.clone(),
        crate::mobile::Timing::default(),
    ));
    voltrus::edition::register_mobile_push_sender(mobile.clone());

    let oidc = OidcConfig {
        enabled: ctx.config.oidc_enabled,
        issuer: ctx.config.oidc_issuer.clone(),
        audience: ctx.config.oidc_audience.clone(),
        jwks_url: ctx.config.oidc_jwks_url.clone(),
        role_claim: ctx.config.oidc_role_claim.clone(),
        admin_role: ctx.config.oidc_admin_role.clone(),
    }
    .with_defaults();
    // Bearer validation fetches the same provider's keys: it trusts `sso.oidc.ca_cert*` too.
    let jwks = match crate::sso::config::SsoConfig::load(&ctx.config_path).and_then(|c| {
        crate::sso::config::with_extra_ca(
            reqwest::Client::builder().timeout(std::time::Duration::from_secs(15)),
            &c.oidc.ca_cert,
            &c.oidc.ca_cert_file,
        )
        .and_then(|b| b.build().map_err(|e| e.to_string()))
        .map_err(|e| anyhow::anyhow!("sso.oidc: {e}"))
    }) {
        Ok(http) => JwksManager::with_client(&oidc.jwks_url, http),
        Err(e) => {
            tracing::error!("OIDC bearer keys use the default CA roots: {e:#}");
            JwksManager::new(&oidc.jwks_url)
        }
    };
    if oidc.enabled {
        crate::sso::oidc::spawn_jwks_refresh(jwks.clone());
        tracing::info!("OIDC enabled, issuer: {}", oidc.issuer);
    }

    let sso = SsoRuntime::start(&ctx.config_path, &oidc).await;

    let ha_state = HaState::build(
        &ctx.config.ha,
        ctx.storage.clone(),
        ctx.poller_manager.clone(),
    )
    .unwrap_or_else(|e| {
        tracing::error!("Hot standby could not be set up: {e:#}");
        HaState::disabled()
    });

    let snapshot_dir = std::path::Path::new(&ctx.config.db_path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("snapshots")
        .to_string_lossy()
        .into_owned();
    let runtime = Runtime {
        config: ctx.config,
        storage: ctx.storage.clone(),
        cache: ctx.cache,
        ws_manager: ctx.ws_manager,
        poller_manager: ctx.poller_manager,
        license_status: ctx.license_status.clone(),
        email_notifier: ctx.email_notifier,
        hub: HubManager::new(),
        // Snapshots are kept next to the database, like the reports.
        stream_proxy: Arc::new(StreamProxy::new(&snapshot_dir)),
        ha_state,
        oidc,
        jwks,
        sso,
        mobile: mobile.clone(),
        hub_started: AtomicBool::new(false),
        scheduler_started: AtomicBool::new(false),
        ha_started: AtomicBool::new(false),
        video_started: AtomicBool::new(false),
        energy_started: AtomicBool::new(false),
    };
    if RUNTIME.set(runtime).is_err() {
        tracing::warn!("enterprise runtime was already started");
        return;
    }

    // The add-on's Part 11 and energy tables exist before hot standby installs
    // its replication triggers.
    if let Err(e) = ctx
        .storage
        .with_conn(|c| {
            crate::compliance::policy::ensure_schema(c)?;
            crate::compliance::export::ensure_schema(c)?;
            crate::energy::ensure_schema(c)?;
            Ok(())
        })
        .await
    {
        tracing::error!("Part 11 and energy tables could not be created: {e:#}");
    }

    // The installation id (installation-bound licences). Licence resolution created it
    // at boot, before hot standby installed its capture triggers, so that first insert
    // was never logged: the active node logs the row now, which ships it to the standby
    // and gives the pair one id.
    let active = voltrus::node_role::is_active();
    if let Err(e) = ctx
        .storage
        .with_conn(move |c| {
            licensing::installation::ensure(c)?;
            if active && crate::ha::store::has_triggers(c)? {
                crate::ha::store::install_triggers(c)?;
                licensing::installation::announce(c)?;
            }
            Ok(())
        })
        .await
    {
        tracing::error!("The installation id could not be prepared: {e:#}");
    }

    licensing::online::spawn_renewal_task(ctx.storage, ctx.license_status);
    // The partner of a licensed hot standby node runs with the licence it borrowed.
    licensing::pair::publish().await;
    rt().apply_license_effects().await;
    mobile.spawn();
}
