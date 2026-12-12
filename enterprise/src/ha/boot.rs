//! Deciding the role of this node before any device poller starts.
//!
//! The core calls [`resolve_node_role`] right after the licence is resolved. The
//! decision must be made here, not later, because a node that starts as the
//! wrong role would poll devices for the seconds it takes to find out.
//!
//! The recorded role (in the database) rules after the first start; `ha.role`
//! only chooses the role of a node that has no record yet. A node that was
//! primary does not simply resume: it first asks its peer and its witness, so a
//! restarted old primary never comes up beside the primary that replaced it.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::time::timeout;
use voltrus::license::LicenseStatus;
use voltrus::models::AppConfig;
use voltrus::node_role::Start;
use voltrus::storage::Storage;

use super::HaRole;
use super::link::LinkSecurity;
use super::node::Boot;
use super::settings::{HaSettings, InitialRole};
use super::store::{self, NodeRecord, StoredRole};
use super::wire::{Hello, Msg, PROTOCOL_VERSION, WireRole};
use super::witness::{Reply, Witness};
use crate::licensing::pair;

/// Paths a passive node still accepts writes on: sign-in, the pair's own
/// controls, and the machine-bound licence activation.
const PASSIVE_WRITE_EXEMPTIONS: &[&str] = &["/api/v1/auth/", "/api/v1/ha/", "/api/license/"];

/// The opt-out of the H1 check (grid review): `ha.allow_writes_without_arbiter: true`
/// in the config file starts a pair without an arbiter witness although it has
/// writable tags.
pub const ALLOW_WRITES_WITHOUT_ARBITER_KEY: &str = "allow_writes_without_arbiter";

/// The same opt-out as an environment variable (`1`, `true` or `yes`), for
/// deployments that set the node up through its environment (containers).
pub const ALLOW_WRITES_WITHOUT_ARBITER_ENV: &str = "VOLTRUS_HA_ALLOW_WRITES_WITHOUT_ARBITER";

/// The tags a write can go out through: every device write path of the core (the
/// command queue for Modbus, S7, OPC UA, EtherNet/IP, MQTT, DNP3 and BACnet, and the
/// direct Voltrus PLC write) requires the tag's write policy to say `writable`.
/// Internal tags (source type `internal`) are left out: a write to one stores a
/// value and reaches no device. Returns how many there are and the keys of the
/// first few.
fn writable_tags(c: &rusqlite::Connection) -> rusqlite::Result<(i64, Vec<String>)> {
    let count = c.query_row(
        "SELECT COUNT(*) FROM data_sources WHERE writable != 0 AND source_type != 'internal'",
        [],
        |r| r.get(0),
    )?;
    let mut stmt =
        c.prepare("SELECT key FROM data_sources WHERE writable != 0 AND source_type != 'internal' ORDER BY id LIMIT 5")?;
    let keys = stmt
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    Ok((count, keys))
}

/// `ha.allow_writes_without_arbiter` from the config file text. The core's `ha:`
/// section has no field for it (the core ignores keys it does not know), so the
/// add-on reads it from the file itself.
fn allowed_in_config(yaml: &str) -> bool {
    serde_yaml_neo::from_str::<serde_yaml_neo::Value>(yaml)
        .ok()
        .and_then(|v| {
            v.get("ha")?
                .get(ALLOW_WRITES_WITHOUT_ARBITER_KEY)?
                .as_bool()
        })
        .unwrap_or(false)
}

/// Whether the operator opted out, in the config file or the environment. The
/// config file is the one the core server loaded: its first argument, or
/// `config.yaml` (as in the core's `main`).
fn allowed_by_operator() -> bool {
    let env = std::env::var(ALLOW_WRITES_WITHOUT_ARBITER_ENV)
        .is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "config.yaml".to_string());
    env || std::fs::read_to_string(path).is_ok_and(|y| allowed_in_config(&y))
}

/// Without an arbiter witness a broken pair link makes both nodes active, and both
/// write to the devices until the link heals (hot-standby.md, Choosing the witness).
/// A pair that can write to devices must therefore run an arbiter, or say
/// explicitly that it accepts the risk.
fn check_writes_need_arbiter(
    witness_kind: Option<&str>,
    writable: (i64, &[String]),
    allowed: bool,
) -> Result<()> {
    let (count, keys) = writable;
    if witness_kind == Some("arbiter") || count == 0 {
        return Ok(());
    }
    let witness = match witness_kind {
        Some(k) => format!("a {k} witness"),
        None => "no witness".to_string(),
    };
    if allowed {
        tracing::warn!(
            "HA: {count} writable tag(s) with {witness}; starting because \
             ha.{ALLOW_WRITES_WITHOUT_ARBITER_KEY} is set. A broken pair link lets both nodes \
             write to the devices."
        );
        return Ok(());
    }
    let more = if count > keys.len() as i64 {
        format!(" and {} more", count - keys.len() as i64)
    } else {
        String::new()
    };
    bail!(
        "hot standby refuses to start: {count} tag(s) are writable ({}{more}) and the pair runs \
         with {witness}. Without an arbiter, a broken link between the two nodes makes both \
         active and both write to the devices until the link heals. Configure \
         ha.witness.kind: arbiter on both nodes (docs/enterprise/hot-standby.md, Choosing the \
         witness), make the tags read-only, or set ha.{ALLOW_WRITES_WITHOUT_ARBITER_KEY}: true \
         (or {ALLOW_WRITES_WITHOUT_ARBITER_ENV}=1) to start anyway.",
        keys.join(", ")
    )
}

pub(super) struct BootInfo {
    pub settings: HaSettings,
    pub security: LinkSecurity,
    pub boot: Boot,
    pub record: NodeRecord,
}

static BOOT: Mutex<Option<BootInfo>> = Mutex::new(None);

pub(super) fn take() -> Option<BootInfo> {
    BOOT.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn hello(node_id: &str, role: WireRole, epoch: u64) -> Hello {
    Hello {
        proto: PROTOCOL_VERSION,
        node_id: node_id.to_string(),
        role,
        epoch,
        applied_seq: 0,
        needs_full_sync: false,
        max_seq: 0,
        version: env!("CARGO_PKG_VERSION").to_string(),
        now_ms: voltrus::timeutil::now_millis(),
    }
}

/// Ask the peer who it is and what it holds. `None` when it cannot be reached.
async fn probe_peer(
    security: &LinkSecurity,
    settings: &HaSettings,
    mine: Hello,
) -> Result<Option<Hello>> {
    let wait = settings.failover_timeout().max(Duration::from_secs(2));
    let attempt = async {
        let link = security.dial(&settings.peer_address, wait).await?;
        let mut peer = link.into_peer(wait);
        peer.send(&Msg::Hello(mine)).await?;
        match peer.recv().await {
            Some(Ok(Msg::Hello(h))) => Ok::<_, anyhow::Error>(h),
            Some(Ok(Msg::Reject { reason })) => bail!("peer refused: {reason}"),
            _ => bail!("peer sent no hello"),
        }
    };
    match timeout(wait, attempt).await {
        Ok(Ok(h)) => {
            if h.node_id == settings.node_id {
                bail!(
                    "both nodes are called '{}': give each node its own ha.node_id",
                    h.node_id
                );
            }
            Ok(Some(h))
        }
        _ => Ok(None),
    }
}

/// The core's `Extension::resolve_node_role`.
pub async fn resolve_node_role(
    config: &AppConfig,
    storage: &Storage,
    license: &LicenseStatus,
) -> Result<Start> {
    pair::set_own(license.clone());
    if !config.ha.enabled {
        // Capture triggers without a consumer would fill the database: remove them.
        storage
            .with_conn(|c| {
                if store::has_triggers(c)? {
                    store::teardown(c)?;
                }
                Ok(())
            })
            .await?;
        // A licence borrowed from a former partner covers a pair only.
        pair::clear(storage).await?;
        return Ok(Start::default());
    }
    if !license.tier().ha() {
        // One licence covers the pair: the partner of the licensed node runs with the
        // licence it received over the pair link (see licensing::pair).
        if let Err(e) = pair::load(storage).await {
            tracing::warn!("Could not read the licence shared by the pair partner: {e:#}");
        }
        if !pair::effective(license.clone()).tier().ha() {
            if pair::has_share() {
                // The partner's licence lapsed here (it was away longer than the grace
                // period): stay in the pair, so the partner can rejoin and confirm it
                // again, with the add-on features off meanwhile.
                tracing::warn!(
                    "Hot standby: the licence shared by the pair partner is no longer in force; this node stays in the pair with the add-on features off until the partner is back"
                );
            } else if is_standby(config, storage).await? {
                tracing::warn!(
                    "Hot standby: this node has no licence of its own. It joins as the standby and runs with the licence of its partner once that arrives over the pair link; it cannot take over before."
                );
            } else {
                return unlicensed(config).await;
            }
        }
    }

    let settings = HaSettings::from_config(&config.ha).context("invalid ha configuration")?;
    let writable = storage.with_conn(|c| Ok(writable_tags(c)?)).await?;
    check_writes_need_arbiter(
        settings.witness.as_ref().map(|w| w.kind.as_str()),
        (writable.0, &writable.1),
        allowed_by_operator(),
    )?;
    let security = LinkSecurity::new(
        &settings.node_id,
        &settings.secret,
        settings
            .tls_files
            .as_ref()
            .map(|(c, k)| (c.as_str(), k.as_str())),
    )?;
    voltrus::node_role::set_passive_write_exemptions(PASSIVE_WRITE_EXEMPTIONS);

    let record = storage
        .with_conn(|c| {
            store::init_schema(c)?;
            store::install_triggers(c)?;
            let record = store::load_node(c)?;
            let health = store::health_default(c, record.is_none())?;
            Ok((record, health))
        })
        .await?;
    let (record, health_default) = record;
    super::health::set_install_default(health_default);
    if !health_default {
        tracing::info!(
            "HA: health-based switchover is off on this upgraded pair unless ha.health.enabled: true (docs/enterprise/hot-standby.md)"
        );
    }

    let mut rec = match record {
        Some(mut r) => {
            r.node_id = settings.node_id.clone();
            r
        }
        None => {
            let (role, epoch, needs_full_sync) = match settings.initial_role {
                InitialRole::Primary => (StoredRole::Primary, 1, false),
                InitialRole::Standby => (StoredRole::Standby, 0, true),
                InitialRole::Auto => {
                    match probe_peer(
                        &security,
                        &settings,
                        hello(&settings.node_id, WireRole::Fenced, 0),
                    )
                    .await?
                    {
                        Some(ph) if ph.role == WireRole::Primary => (StoredRole::Standby, 0, true),
                        // Both fresh and both up: the lower node id leads.
                        Some(ph) if settings.node_id > ph.node_id => (StoredRole::Standby, 0, true),
                        _ => (StoredRole::Primary, 1, false),
                    }
                }
            };
            tracing::info!("HA: first start of this node, role {role:?}");
            NodeRecord {
                node_id: settings.node_id.clone(),
                role,
                epoch,
                applied_seq: 0,
                needs_full_sync,
                peer_running: vec![],
                last_failover_at: None,
                last_failover_reason: None,
            }
        }
    };

    let mut role = match rec.role {
        StoredRole::Primary => HaRole::Primary,
        StoredRole::Standby => HaRole::Standby,
    };

    if role == HaRole::Primary {
        // A node that was primary must not simply resume.
        let peer = probe_peer(
            &security,
            &settings,
            hello(&settings.node_id, WireRole::Primary, rec.epoch),
        )
        .await?;
        if let Some(ph) = &peer {
            let outranked = ph.epoch > rec.epoch
                || (ph.role == WireRole::Primary
                    && ph.epoch == rec.epoch
                    && ph.node_id < settings.node_id);
            if outranked {
                tracing::warn!(
                    "HA: peer {} is already primary at epoch {}; this node starts as its standby",
                    ph.node_id,
                    ph.epoch
                );
                rec.role = StoredRole::Standby;
                rec.epoch = ph.epoch.max(rec.epoch);
                rec.applied_seq = 0;
                rec.needs_full_sync = true;
                role = HaRole::Standby;
            }
        }
        if role == HaRole::Primary {
            let witness = Witness::from_config(settings.witness.as_ref(), &security)?;
            match &witness {
                Witness::None => {}
                Witness::Arbiter { .. } => {
                    let ttl = settings.failover_timeout().max(Duration::from_secs(1));
                    match witness.acquire(&settings.node_id, rec.epoch, ttl).await {
                        Ok(Reply::Granted { epoch }) => rec.epoch = rec.epoch.max(epoch),
                        Ok(Reply::Denied { epoch, holder, .. }) => {
                            tracing::warn!(
                                "HA: the witness lease is held by {holder}; this node starts as its standby"
                            );
                            rec.role = StoredRole::Standby;
                            rec.epoch = epoch.max(rec.epoch);
                            rec.applied_seq = 0;
                            rec.needs_full_sync = true;
                            role = HaRole::Standby;
                        }
                        Err(e) => {
                            tracing::error!(
                                "HA: the witness is unreachable ({e:#}); this node starts fenced"
                            );
                            role = HaRole::Fenced;
                        }
                    }
                }
                Witness::Reachability { .. } => {
                    if peer.is_none() && !witness.reachable().await {
                        tracing::error!(
                            "HA: neither the peer nor the witness host is reachable; this node starts fenced"
                        );
                        role = HaRole::Fenced;
                    }
                }
            }
        }
    }

    let saved = rec.clone();
    storage
        .with_conn(move |c| store::save_node(c, &saved))
        .await?;

    let start = Start {
        active: role == HaRole::Primary,
        passive_polling: settings.standby_polling,
    };
    *BOOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(BootInfo {
        settings,
        security,
        boot: Boot {
            role,
            epoch: rec.epoch,
        },
        record: rec,
    });
    Ok(start)
}

/// HA is configured but the licence does not include it. The node does not
/// take part in a pair, but it must not become a second active node either:
/// a node that was, or is configured as, the standby stays passive.
async fn unlicensed(config: &AppConfig) -> Result<Start> {
    voltrus::node_role::set_passive_write_exemptions(PASSIVE_WRITE_EXEMPTIONS);
    tracing::warn!(
        "Hot standby is configured but the licence does not include it: running as a single node."
    );
    Ok(Start {
        active: true,
        passive_polling: config.ha.standby_polling,
    })
}

/// Whether this node is (recorded as) or is configured to start as the standby.
async fn is_standby(config: &AppConfig, storage: &Storage) -> Result<bool> {
    let recorded = storage
        .with_conn(|c| {
            let exists: i64 = c.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'ha_node')",
                [],
                |r| r.get(0),
            )?;
            if exists == 0 { Ok(None) } else { store::load_node(c) }
        })
        .await?;
    Ok(match recorded {
        Some(r) => r.role == StoredRole::Standby,
        None => config.ha.role == "standby",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("tag{i}")).collect()
    }

    #[test]
    fn read_only_pairs_start_with_any_witness() {
        for kind in [None, Some("tcp"), Some("http"), Some("arbiter")] {
            assert!(check_writes_need_arbiter(kind, (0, &[]), false).is_ok());
        }
    }

    #[test]
    fn writable_tags_need_an_arbiter_or_the_opt_out() {
        let k = keys(5);
        assert!(check_writes_need_arbiter(Some("arbiter"), (7, &k), false).is_ok());
        for kind in [None, Some("tcp"), Some("http")] {
            let e = check_writes_need_arbiter(kind, (7, &k), false)
                .unwrap_err()
                .to_string();
            assert!(e.contains("7 tag(s) are writable"), "{e}");
            assert!(e.contains("tag1, tag2, tag3, tag4, tag5 and 2 more"), "{e}");
            assert!(e.contains("ha.witness.kind: arbiter"), "{e}");
            assert!(e.contains("ha.allow_writes_without_arbiter: true"), "{e}");
            assert!(e.contains(ALLOW_WRITES_WITHOUT_ARBITER_ENV), "{e}");
            assert!(!e.contains("  "), "one line, no runs of spaces: {e}");
            assert!(check_writes_need_arbiter(kind, (7, &k), true).is_ok());
        }
    }

    #[test]
    fn the_opt_out_is_read_from_the_ha_section() {
        assert!(allowed_in_config(
            "server_port: 1\nha:\n  enabled: true\n  allow_writes_without_arbiter: true\n"
        ));
        assert!(!allowed_in_config(
            "ha:\n  enabled: true\n  allow_writes_without_arbiter: false\n"
        ));
        assert!(!allowed_in_config("ha:\n  enabled: true\n"));
        assert!(!allowed_in_config("allow_writes_without_arbiter: true\n"));
        assert!(!allowed_in_config(": not yaml ["));
    }

    #[tokio::test]
    async fn only_device_tags_whose_write_policy_says_writable_count() {
        let storage = Storage::new_in_memory().unwrap();
        storage
            .with_conn(|c| {
                c.execute_batch(
                    "INSERT INTO data_sources (key, name, min_val, max_val, warn_val, crit_val, base_val, source_type, writable)
                     VALUES ('pv', 'pv', 0, 1, 0, 0, 0, 'modbus', 0),
                            ('sp', 'sp', 0, 1, 0, 0, 0, 'modbus', 1),
                            ('breaker', 'breaker', 0, 1, 0, 0, 0, 'dnp3', 1),
                            ('line_oee', 'line_oee', 0, 100, 0, 0, 0, 'internal', 1);",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let (count, keys) = storage.with_conn(|c| Ok(writable_tags(c)?)).await.unwrap();
        assert_eq!(count, 2);
        assert_eq!(keys, vec!["sp".to_string(), "breaker".to_string()]);
    }
}
