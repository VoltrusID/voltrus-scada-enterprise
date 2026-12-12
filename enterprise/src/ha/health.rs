//! Health-based switchover: the active node hands over when it is alive but
//! worse off than its standby (it lost its device connections, its database,
//! its disk): each server's error state decides, not only whether it is alive.
//!
//! * **Error score** ([`Health::error`], 0 = all well): each node works out its
//!   own every `probe_interval_ms` from
//!   - the devices it cannot reach: `weight_devices` × unreachable / total. Both
//!     nodes probe the same endpoints the same way (a TCP connect to each
//!     configured Modbus, S7, EtherNet/IP and OPC UA device), so a device that is
//!     off counts against both and a node whose field network is cut counts
//!     against that node only;
//!   - its database: `weight_storage` when a read fails, or, on the active node,
//!     while the historian's writes fail (samples are queued);
//!   - its disk: `weight_disk` when the database's volume has less than
//!     `disk_min_free_pct` free.
//! * The score travels with every heartbeat (primary) and heartbeat answer
//!   (standby).
//! * **Decision, on the standby** ([`Arbiter`]): the primary's score must exceed
//!   the standby's by at least `margin`, without a break, for `hold_secs`. Then
//!   the standby asks for a controlled switchover, the same path as
//!   `POST /api/v1/ha/force-failover`. Against flapping: the hold resets as soon
//!   as the margin is not met (a device link that keeps coming back never
//!   triggers), and no health switchover happens within `hold_down_secs` of any
//!   role change of the node (so a pair never hands back and forth).
//!
//! ```yaml
//! ha:
//!   health:
//!     enabled: true
//!     margin: 30
//!     hold_secs: 10
//!     hold_down_secs: 300
//! ```

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// `ha.health` in the config file (the core's `ha:` section has no field for
/// it, so the add-on reads it from the file, as `allow_writes_without_arbiter`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct HealthConfig {
    pub enabled: bool,
    pub margin: u32,
    pub hold_secs: u64,
    pub hold_down_secs: u64,
    pub probe_interval_ms: u64,
    pub probe_timeout_ms: u64,
    pub weight_devices: u32,
    pub weight_storage: u32,
    pub weight_disk: u32,
    pub disk_min_free_pct: f64,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            margin: 30,
            hold_secs: 10,
            hold_down_secs: 300,
            probe_interval_ms: 2000,
            probe_timeout_ms: 1000,
            weight_devices: 100,
            weight_storage: 100,
            weight_disk: 30,
            disk_min_free_pct: 5.0,
        }
    }
}

impl HealthConfig {
    /// `ha.health` from the config file text; defaults when absent or invalid.
    /// `install_default` is `enabled` when the file does not set
    /// `ha.health.enabled` (see [`install_default`]).
    pub fn from_yaml_with(yaml: &str, install_default: bool) -> Self {
        let parsed = serde_yaml_neo::from_str::<serde_yaml_neo::Value>(yaml)
            .ok()
            .and_then(|v| v.get("ha")?.get("health").cloned());
        let explicit = parsed
            .as_ref()
            .and_then(|h| h.get("enabled"))
            .and_then(|e| e.as_bool());
        let mut cfg = match parsed {
            None => Self::default(),
            Some(v) => match serde_yaml_neo::from_value::<Self>(v) {
                Ok(c) => c.clamped(),
                Err(e) => {
                    tracing::warn!("HA: ha.health is not valid ({e}); using the defaults");
                    Self::default()
                }
            },
        };
        cfg.enabled = explicit.unwrap_or(install_default);
        cfg
    }

    /// As [`Self::from_yaml_with`] for a new install (health switchover on).
    pub fn from_yaml(yaml: &str) -> Self {
        Self::from_yaml_with(yaml, true)
    }

    /// From the config file the core server loaded (its first argument, or
    /// `config.yaml`).
    pub fn load() -> Self {
        let path = std::env::args()
            .nth(1)
            .filter(|a| !a.starts_with('-'))
            .unwrap_or_else(|| "config.yaml".to_string());
        let default = install_default();
        let mut cfg = std::fs::read_to_string(path)
            .map(|y| Self::from_yaml_with(&y, default))
            .unwrap_or_else(|_| Self {
                enabled: default,
                ..Self::default()
            });
        // VOLTRUS_HA_HEALTH=1/0 (containers) wins over the file.
        if let Ok(v) = std::env::var("VOLTRUS_HA_HEALTH") {
            match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "yes" | "on" => cfg.enabled = true,
                "0" | "false" | "no" | "off" => cfg.enabled = false,
                _ => {}
            }
        }
        cfg
    }

    fn clamped(mut self) -> Self {
        self.margin = self.margin.max(1);
        self.probe_interval_ms = self.probe_interval_ms.clamp(200, 60_000);
        self.probe_timeout_ms = self.probe_timeout_ms.clamp(100, self.probe_interval_ms);
        self
    }

    /// A peer score older than this is not used.
    pub fn stale_after(&self) -> Duration {
        Duration::from_millis(self.probe_interval_ms * 3 + 2000)
    }
}

/// Whether health switchover is on when the config does not say: on for a
/// node that first started with a build that has it, off for a pair that ran
/// before (an upgrade keeps liveness-only failover until the operator turns
/// it on). Decided once per node at its first start with health support and
/// kept in the node-local table `ha_local` (see `store::health_default`).
static INSTALL_DEFAULT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn set_install_default(on: bool) {
    INSTALL_DEFAULT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn install_default() -> bool {
    INSTALL_DEFAULT.load(std::sync::atomic::Ordering::Relaxed)
}

/// One node's health, sent to the partner.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Health {
    /// 0 = all well; the higher, the worse.
    pub error: u32,
    pub devices_up: u32,
    pub devices: u32,
    pub storage_ok: bool,
    pub disk_low: bool,
}

/// The error score of these observations.
pub fn score(
    cfg: &HealthConfig,
    devices_up: u32,
    devices: u32,
    storage_ok: bool,
    disk_low: bool,
) -> Health {
    let mut error = 0u32;
    if devices > 0 {
        let down = devices.saturating_sub(devices_up) as u64;
        error += ((cfg.weight_devices as u64 * down + devices as u64 / 2) / devices as u64) as u32;
    }
    if !storage_ok {
        error += cfg.weight_storage;
    }
    if disk_low {
        error += cfg.weight_disk;
    }
    Health {
        error,
        devices_up,
        devices,
        storage_ok,
        disk_low,
    }
}

/// What the standby should do after one look at both scores.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing to do.
    Idle,
    /// The primary is worse by the margin since this long; keep watching.
    Holding(Duration),
    /// The primary has been worse long enough: ask for the switchover.
    Switch(String),
}

/// The standby's switchover decision, with hold and hold-down.
#[derive(Debug)]
pub struct Arbiter {
    margin: u32,
    hold: Duration,
    hold_down: Duration,
    worse_since: Option<Instant>,
    quiet_until: Instant,
}

impl Arbiter {
    /// A new arbiter stays quiet for one hold time (scores need a first probe).
    pub fn new(cfg: &HealthConfig, now: Instant) -> Self {
        let hold = Duration::from_secs(cfg.hold_secs);
        Self {
            margin: cfg.margin,
            hold,
            hold_down: Duration::from_secs(cfg.hold_down_secs),
            worse_since: None,
            quiet_until: now + hold,
        }
    }

    /// The node changed role: no health switchover for the hold-down time.
    pub fn role_changed(&mut self, now: Instant) {
        self.worse_since = None;
        self.quiet_until = self.quiet_until.max(now + self.hold_down);
    }

    pub fn worse_since(&self) -> Option<Instant> {
        self.worse_since
    }

    pub fn quiet_until(&self) -> Instant {
        self.quiet_until
    }

    /// One look: `own` is the standby's score, `primary` the primary's; `None`
    /// when unknown or stale.
    pub fn step(&mut self, now: Instant, own: Option<Health>, primary: Option<Health>) -> Verdict {
        let (Some(own), Some(primary)) = (own, primary) else {
            self.worse_since = None;
            return Verdict::Idle;
        };
        if primary.error < own.error.saturating_add(self.margin) {
            self.worse_since = None;
            return Verdict::Idle;
        }
        let since = *self.worse_since.get_or_insert(now);
        let held = now.saturating_duration_since(since);
        if held < self.hold || now < self.quiet_until {
            return Verdict::Holding(held);
        }
        self.worse_since = None;
        Verdict::Switch(format!(
            "health: the primary's error score {} (devices {}/{} reachable{}{}) exceeded this node's {} by at least {} for {} s",
            primary.error,
            primary.devices_up,
            primary.devices,
            if primary.storage_ok {
                ""
            } else {
                ", database failing"
            },
            if primary.disk_low { ", disk low" } else { "" },
            own.error,
            self.margin,
            held.as_secs()
        ))
    }
}

// ── Measuring ──

/// The `host:port` of every configured device a TCP connect can check.
pub async fn device_endpoints(storage: &voltrus::storage::Storage) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(devs) = storage.get_all_device_configs().await {
        out.extend(devs.iter().map(|d| format!("{}:{}", d.ip, d.port)));
    }
    if let Ok(devs) = storage.get_all_s7_device_configs().await {
        out.extend(devs.iter().filter_map(|d| host_port(&d.url, 102)));
    }
    if let Ok(devs) = storage.get_all_enip_device_configs().await {
        out.extend(devs.iter().filter_map(|d| host_port(&d.url, 44818)));
    }
    if let Ok(devs) = storage.get_all_opcua_device_configs().await {
        out.extend(devs.iter().filter_map(|d| host_port(&d.url, 4840)));
    }
    out.sort();
    out.dedup();
    out
}

/// `host:port` of a device URL (`opc.tcp://h:4840/path`, `s7://h`, `h:102`, `h`).
pub fn host_port(url: &str, default_port: u16) -> Option<String> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let hostport = rest.split(['/', '?']).next()?.trim();
    if hostport.is_empty() {
        return None;
    }
    // [v6]:port, host:port, host
    if let Some(v6) = hostport.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse().ok())
            .unwrap_or(default_port);
        return Some(format!("[{h}]:{port}"));
    }
    match hostport.rsplit_once(':') {
        Some((h, p)) if p.parse::<u16>().is_ok() && !h.contains(':') => Some(format!("{h}:{p}")),
        _ => Some(format!("{hostport}:{default_port}")),
    }
}

/// How many of `endpoints` accept a TCP connection within `timeout`.
pub async fn reachable(endpoints: &[String], timeout: Duration) -> u32 {
    let probes = endpoints.iter().map(|ep| async move {
        matches!(
            tokio::time::timeout(timeout, tokio::net::TcpStream::connect(ep.as_str())).await,
            Ok(Ok(_))
        )
    });
    futures_util::future::join_all(probes)
        .await
        .into_iter()
        .filter(|ok| *ok)
        .count() as u32
}

/// Whether the volume holding `path` has less than `min_free_pct` free.
pub fn disk_low(path: &std::path::Path, min_free_pct: f64) -> bool {
    let path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let best = disks
        .list()
        .iter()
        .filter(|d| path.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len());
    match best {
        Some(d) if d.total_space() > 0 => {
            (d.available_space() as f64 / d.total_space() as f64) * 100.0 < min_free_pct
        }
        _ => false,
    }
}

/// Test nodes only: `VOLTRUS_HA_TEST_HEALTH_FILE` names a file whose number
/// replaces the measured error score (both nodes of a test pair run on one
/// host and reach the same devices).
#[cfg(feature = "ha-test-node")]
pub fn test_override() -> Option<Health> {
    let path = std::env::var("VOLTRUS_HA_TEST_HEALTH_FILE").ok()?;
    let error = std::fs::read_to_string(path).ok()?.trim().parse().ok()?;
    Some(Health {
        error,
        ..Default::default()
    })
}

#[cfg(not(feature = "ha-test-node"))]
pub fn test_override() -> Option<Health> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(error: u32) -> Option<Health> {
        Some(Health {
            error,
            ..Default::default()
        })
    }

    fn cfg(margin: u32, hold: u64, hold_down: u64) -> HealthConfig {
        HealthConfig {
            margin,
            hold_secs: hold,
            hold_down_secs: hold_down,
            ..Default::default()
        }
    }

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    /// Feed `samples` (time s, standby error, primary error) and return the
    /// time of the first switch.
    fn run(a: &mut Arbiter, t0: Instant, samples: &[(f64, u32, u32)]) -> Option<f64> {
        samples.iter().find_map(|&(t, own, primary)| {
            matches!(a.step(t0 + secs(t), h(own), h(primary)), Verdict::Switch(_)).then_some(t)
        })
    }

    fn every(from: f64, to: f64, step: f64, f: impl Fn(f64) -> (u32, u32)) -> Vec<(f64, u32, u32)> {
        let mut out = Vec::new();
        let mut t = from;
        while t <= to {
            let (own, primary) = f(t);
            out.push((t, own, primary));
            t += step;
        }
        out
    }

    #[test]
    fn a_primary_that_lost_its_devices_hands_over_after_the_hold() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 300), t0);
        // All well for 20 s, then the primary loses every device.
        let s = every(0.0, 60.0, 1.0, |t| (0, if t >= 20.0 { 100 } else { 0 }));
        assert_eq!(run(&mut a, t0, &s), Some(30.0));
    }

    #[test]
    fn a_flapping_device_link_never_triggers() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 300), t0);
        // Down 8 s, up 2 s, for ten minutes.
        let s = every(0.0, 600.0, 1.0, |t| {
            (0, if (t as u64) % 10 < 8 { 100 } else { 0 })
        });
        assert_eq!(run(&mut a, t0, &s), None);
    }

    #[test]
    fn both_nodes_degraded_alike_stay_as_they_are() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 300), t0);
        // The PLC is off: both lose it. Then one device more is lost on the primary only.
        let s = every(0.0, 120.0, 1.0, |t| {
            (100, if t >= 60.0 { 120 } else { 100 })
        });
        assert_eq!(
            run(&mut a, t0, &s),
            None,
            "20 points apart is under the margin"
        );
    }

    #[test]
    fn both_degraded_but_the_standby_clearly_better_hands_over() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 300), t0);
        let s = every(0.0, 60.0, 1.0, |_| (50, 100));
        assert_eq!(run(&mut a, t0, &s), Some(10.0));
    }

    #[test]
    fn no_hand_back_within_the_hold_down() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 300), t0);
        // This node was just handed the standby role by a health switchover at 0 s.
        a.role_changed(t0);
        // The new primary now does worse than this one, from 5 s on.
        let s = every(0.0, 400.0, 1.0, |t| (0, if t >= 5.0 { 100 } else { 0 }));
        assert_eq!(
            run(&mut a, t0, &s),
            Some(300.0),
            "only once the hold-down is over"
        );
    }

    #[test]
    fn unknown_or_stale_scores_reset_the_hold() {
        let t0 = Instant::now();
        let mut a = Arbiter::new(&cfg(30, 10, 0), t0);
        for t in 0..9 {
            assert!(!matches!(
                a.step(t0 + secs(t as f64), h(0), h(100)),
                Verdict::Switch(_)
            ));
        }
        assert_eq!(a.step(t0 + secs(9.0), h(0), None), Verdict::Idle);
        assert!(matches!(
            a.step(t0 + secs(10.0), h(0), h(100)),
            Verdict::Holding(_)
        ));
    }

    #[test]
    fn the_score_weighs_devices_storage_and_disk() {
        let c = HealthConfig::default();
        assert_eq!(score(&c, 10, 10, true, false).error, 0);
        assert_eq!(score(&c, 0, 10, true, false).error, 100);
        assert_eq!(score(&c, 7, 10, true, false).error, 30);
        assert_eq!(
            score(&c, 0, 0, true, false).error,
            0,
            "no devices, nothing to lose"
        );
        assert_eq!(score(&c, 10, 10, false, true).error, 130);
    }

    #[test]
    fn device_urls_become_host_and_port() {
        assert_eq!(
            host_port("opc.tcp://plc1:4841/UA/Server", 4840).unwrap(),
            "plc1:4841"
        );
        assert_eq!(host_port("opc.tcp://plc1/UA", 4840).unwrap(), "plc1:4840");
        assert_eq!(host_port("10.0.0.5", 102).unwrap(), "10.0.0.5:102");
        assert_eq!(host_port("10.0.0.5:1102", 102).unwrap(), "10.0.0.5:1102");
        assert_eq!(
            host_port("[fe80::1]:44818", 44818).unwrap(),
            "[fe80::1]:44818"
        );
        assert_eq!(host_port("", 102), None);
    }

    #[test]
    fn the_config_comes_from_ha_health() {
        let c = HealthConfig::from_yaml(
            "ha:\n  enabled: true\n  health:\n    margin: 50\n    hold_secs: 3\n",
        );
        assert_eq!((c.margin, c.hold_secs, c.hold_down_secs), (50, 3, 300));
        assert!(c.enabled);
        assert_eq!(
            HealthConfig::from_yaml("ha:\n  enabled: true\n"),
            HealthConfig::default()
        );
        assert!(!HealthConfig::from_yaml("ha:\n  health:\n    enabled: false\n").enabled);
        // An upgraded pair: off unless the file turns it on.
        let up = |y: &str| HealthConfig::from_yaml_with(y, false).enabled;
        assert!(!up("ha:\n  enabled: true\n"));
        assert!(
            !up("ha:\n  health:\n    margin: 40\n"),
            "settings alone do not turn it on"
        );
        assert!(up("ha:\n  health:\n    enabled: true\n"));
    }
}
