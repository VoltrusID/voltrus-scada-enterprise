//! Hot standby with two real nodes.
//!
//! Each node is a `voltrus-ha-test-node` process (the real add-on with a stub
//! Enterprise licence) with its own temp database, config and ports. The tests
//! talk to them over HTTP like a client and read and write their SQLite files
//! like an external process would.
//!
//! Run:  cargo test --features ha-test-node --test ha_pair -- --nocapture --test-threads=1
//! The measurements print as `MEASURED ...` lines. `--ignored` adds the trigger
//! overhead benchmark.

#![cfg(unix)]

use std::net::TcpListener as StdListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::sleep;

const SECRET: &str = "ha-test-shared-secret-0123456789abcdef0123456789";
const AUTH_SECRET: &str = "ha-test-auth-secret-0123456789abcdef";
const PASSWORD: &str = "ha-test-password-1";

/// The tests start real processes and measure time: run them one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

// ── a node process ──

struct Node {
    name: &'static str,
    dir: PathBuf,
    http: u16,
    ha: u16,
    /// Where this node dials its peer: the peer's HA port, or a proxy in front of it.
    peer: String,
    role: &'static str,
    witness: Option<String>,
    /// `witness.timeout_ms` (default 1000).
    witness_timeout_ms: u64,
    ha_enabled: bool,
    extra_yaml: String,
    /// Extra lines of the `ha:` section (indented by two spaces).
    ha_extra: String,
    /// Extra environment of the process (the pair licensing test sets the machine
    /// and the real licence check).
    env: Vec<(&'static str, String)>,
    child: Option<Child>,
}

impl Node {
    fn new(root: &Path, name: &'static str, role: &'static str, peer: String) -> Self {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Node {
            name,
            dir,
            http: free_port(),
            ha: free_port(),
            peer,
            role,
            witness: None,
            witness_timeout_ms: 1000,
            ha_enabled: true,
            extra_yaml: String::new(),
            ha_extra: String::new(),
            env: Vec::new(),
            child: None,
        }
    }

    fn db(&self) -> PathBuf {
        self.dir.join("data.db")
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.http)
    }

    fn config(&self) -> String {
        let mut y = format!(
            "server_port: {}\nserver_host: \"127.0.0.1\"\ndb_path: \"{}\"\npersist_interval_secs: 1\ncookie_secure: false\nauth_secret: \"{AUTH_SECRET}\"\n{}",
            self.http,
            self.db().display(),
            self.extra_yaml
        );
        if self.ha_enabled {
            y.push_str(&format!(
                "ha:\n  enabled: true\n  role: {}\n  node_id: {}\n  bind_address: \"127.0.0.1:{}\"\n  peer_address: \"{}\"\n  heartbeat_interval_ms: 200\n  failover_after_missed: 5\n  sync_interval_ms: 50\n  shared_secret: \"{SECRET}\"\n",
                self.role, self.name, self.ha, self.peer
            ));
            y.push_str(&self.ha_extra);
            if let Some(w) = &self.witness {
                y.push_str(&format!(
                    "  witness:\n    kind: arbiter\n    address: \"{w}\"\n    timeout_ms: {}\n",
                    self.witness_timeout_ms
                ));
            }
        }
        y
    }

    fn start(&mut self) {
        assert!(self.child.is_none(), "{} is already running", self.name);
        std::fs::write(self.dir.join("config.yaml"), self.config()).unwrap();
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("node.log"))
            .unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_voltrus-ha-test-node"))
            .arg("config.yaml")
            .current_dir(&self.dir)
            .env("RUST_LOG", "info")
            // Never reach the real activation server from a test.
            .env("VOLTRUS_ACTIVATION_URL", "http://127.0.0.1:9")
            .envs(self.env.iter().map(|(k, v)| (*k, v.as_str())))
            .stdout(Stdio::from(log.try_clone().unwrap()))
            .stderr(Stdio::from(log))
            .spawn()
            .expect("start the test node");
        self.child = Some(child);
    }

    /// Run the node binary once with CLI arguments (as an operator would, e.g.
    /// `--import-activation`), with this node's config and environment.
    fn cli(&self, args: &[&str]) -> (bool, String) {
        std::fs::write(self.dir.join("config.yaml"), self.config()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_voltrus-ha-test-node"))
            .args(args)
            .current_dir(&self.dir)
            .env("VOLTRUS_ACTIVATION_URL", "http://127.0.0.1:9")
            .envs(self.env.iter().map(|(k, v)| (*k, v.as_str())))
            .output()
            .expect("run the test node CLI");
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    }

    /// The process id of the running node.
    fn pid(&self) -> u32 {
        self.child.as_ref().expect("the node runs").id()
    }

    /// kill -9
    fn kill(&mut self) {
        if let Some(mut c) = self.child.take() {
            c.kill().ok();
            c.wait().ok();
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("node.log")).unwrap_or_default()
    }

    fn log_len(&self) -> usize {
        self.log().len()
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        self.kill();
        if std::thread::panicking() {
            let log = self.log();
            let tail: Vec<&str> = log.lines().rev().take(60).collect();
            eprintln!(
                "---- last log lines of {} ----\n{}",
                self.name,
                tail.into_iter().rev().collect::<Vec<_>>().join("\n")
            );
        }
    }
}

// ── HTTP ──

#[derive(Clone)]
struct Api {
    http: reqwest::Client,
    cookie: String,
}

impl Api {
    async fn login(node: &Node) -> Api {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let resp = http
            .post(node.url("/api/v1/auth/login"))
            .json(&json!({"username": "admin", "password": PASSWORD}))
            .send()
            .await
            .expect("login request");
        assert_eq!(resp.status(), 200, "login on {}", node.name);
        let cookie = resp
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .find(|c| c.starts_with("voltrus_token="))
            .expect("session cookie")
            .split(';')
            .next()
            .unwrap()
            .to_string();
        Api { http, cookie }
    }

    async fn call(
        &self,
        method: reqwest::Method,
        node: &Node,
        path: &str,
        body: Option<Value>,
    ) -> Option<(u16, Value, Option<String>)> {
        let mut req = self
            .http
            .request(method, node.url(path))
            .header("Cookie", &self.cookie);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.ok()?;
        let status = resp.status().as_u16();
        let role_header = resp
            .headers()
            .get("x-voltrus-node-role")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let v = resp.json::<Value>().await.unwrap_or(Value::Null);
        Some((status, v, role_header))
    }

    async fn get(&self, node: &Node, path: &str) -> Option<(u16, Value)> {
        self.call(reqwest::Method::GET, node, path, None)
            .await
            .map(|(s, v, _)| (s, v))
    }

    async fn post(
        &self,
        node: &Node,
        path: &str,
        body: Value,
    ) -> Option<(u16, Value, Option<String>)> {
        self.call(reqwest::Method::POST, node, path, Some(body))
            .await
    }

    async fn status(&self, node: &Node) -> Option<Value> {
        match self.get(node, "/api/v1/ha/status").await {
            Some((200, v)) => Some(v),
            _ => None,
        }
    }
}

async fn wait_until<T, F, Fut>(what: &str, within: Duration, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let start = Instant::now();
    loop {
        if let Some(v) = f().await {
            return v;
        }
        assert!(
            start.elapsed() < within,
            "timed out after {within:?} waiting for: {what}"
        );
        sleep(Duration::from_millis(40)).await;
    }
}

/// Waits until the node answers HTTP. Returns the `x-voltrus-node-role` header of
/// its first answer: `standby` when it came up passive, `None` when active.
async fn wait_up(n: &Node) -> Option<String> {
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    wait_until(
        &format!("{} to answer HTTP", n.name),
        Duration::from_secs(60),
        || async {
            let r = http
                .get(n.url("/api/v1/health"))
                .send()
                .await
                .ok()
                .filter(|r| r.status().is_success())?;
            Some(
                r.headers()
                    .get("x-voltrus-node-role")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string),
            )
        },
    )
    .await
}

fn role_of(s: &Value) -> &str {
    s["role"].as_str().unwrap_or("?")
}

fn is_active(s: &Value) -> bool {
    s["active"].as_bool().unwrap_or(false)
}

async fn wait_role(api: &Api, n: &Node, role: &str, within: Duration) -> Value {
    wait_until(&format!("{} to be {role}", n.name), within, || async {
        api.status(n)
            .await
            .filter(|s| role_of(s) == role && (role != "primary" || is_active(s)))
    })
    .await
}

/// A standby that follows and has applied everything.
async fn wait_streaming(api: &Api, standby: &Node) -> Value {
    wait_until(
        &format!("{} to stream", standby.name),
        Duration::from_secs(60),
        || async {
            api.status(standby).await.filter(|s| {
                role_of(s) == "standby"
                    && s["sync_state"] == "streaming"
                    && s["peer_status"] == "connected"
                    && s["can_take_over"] == true
            })
        },
    )
    .await
}

// ── the databases, as an outside process sees them ──

async fn seed_admin(db: &Path) {
    let storage = voltrus::storage::Storage::new(db.to_str().unwrap()).unwrap();
    let hash = voltrus::api::auth::hash_password(PASSWORD);
    storage
        .create_user("admin", &hash, "", "admin")
        .await
        .unwrap();
}

fn ro(db: &Path) -> Option<Connection> {
    Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).ok()
}

/// One number from a query, integer or REAL (`MAX(value)` is REAL).
fn scalar(db: &Path, sql: &str) -> Option<i64> {
    let v = ro(db)?
        .query_row(sql, [], |r| r.get::<_, Option<f64>>(0))
        .ok()
        .flatten()?;
    Some(v as i64)
}

fn exec(db: &Path, sql: &str) {
    let c = Connection::open(db).unwrap();
    c.busy_timeout(Duration::from_secs(5)).unwrap();
    c.execute_batch(sql).unwrap();
}

/// Counts and sums of the tables the tests touch.
fn fingerprint(db: &Path) -> Option<String> {
    let c = ro(db)?;
    let mut out = Vec::new();
    for sql in [
        "SELECT COUNT(*) FROM telemetry",
        "SELECT COALESCE(SUM(value), 0) FROM telemetry",
        "SELECT COUNT(*) FROM modbus_devices",
        "SELECT COUNT(*) FROM modbus_registers",
        "SELECT COUNT(*) FROM alarms",
        "SELECT COUNT(*) FROM users",
        "SELECT COUNT(*) FROM audit_log",
    ] {
        out.push(
            c.query_row(sql, [], |r| r.get::<_, f64>(0))
                .ok()?
                .to_string(),
        );
    }
    Some(out.join("/"))
}

async fn wait_same(a: &Node, b: &Node, what: &str) {
    wait_until(what, Duration::from_secs(30), || async {
        let (fa, fb) = (fingerprint(&a.db())?, fingerprint(&b.db())?);
        (fa == fb).then_some(())
    })
    .await
}

/// A thread inserting one telemetry row every 2 ms into a database file, like
/// the persistence task of a busy node.
struct Writer {
    stop: Arc<AtomicBool>,
    counter: Arc<AtomicI64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Writer {
    fn start(db: PathBuf, device: &'static str) -> Writer {
        let stop = Arc::new(AtomicBool::new(false));
        let counter = Arc::new(AtomicI64::new(0));
        let (s, c) = (stop.clone(), counter.clone());
        let handle = std::thread::spawn(move || {
            let conn = Connection::open(db).unwrap();
            conn.busy_timeout(Duration::from_secs(5)).unwrap();
            let mut i = 0i64;
            while !s.load(Ordering::SeqCst) {
                i += 1;
                let ts = voltrus::timeutil::now_millis();
                if conn
                    .execute(
                        "INSERT INTO telemetry (device_id, timestamp, metric, value) VALUES (?1, ?2, 'seq', ?3)",
                        rusqlite::params![device, ts, i as f64],
                    )
                    .is_err()
                {
                    break;
                }
                c.store(i, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        Writer {
            stop,
            counter,
            handle: Some(handle),
        }
    }

    fn committed(&self) -> i64 {
        self.counter.load(Ordering::SeqCst)
    }

    fn stop(mut self) -> i64 {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            h.join().ok();
        }
        self.committed()
    }
}

/// Counts the moments two nodes report themselves active at once.
struct DualActiveMonitor {
    stop: Arc<AtomicBool>,
    violations: Arc<AtomicU32>,
    samples: Arc<AtomicU32>,
    handle: JoinHandle<()>,
}

impl DualActiveMonitor {
    fn start(api: Api, a_http: u16, b_http: u16) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let violations = Arc::new(AtomicU32::new(0));
        let samples = Arc::new(AtomicU32::new(0));
        let (s, v, n) = (stop.clone(), violations.clone(), samples.clone());
        let handle = tokio::spawn(async move {
            let status = |port: u16| {
                let api = api.clone();
                async move {
                    let r = api
                        .http
                        .get(format!("http://127.0.0.1:{port}/api/v1/ha/status"))
                        .header("Cookie", &api.cookie)
                        .timeout(Duration::from_millis(400))
                        .send()
                        .await
                        .ok()?;
                    r.json::<Value>().await.ok()
                }
            };
            while !s.load(Ordering::SeqCst) {
                let (a, b) = tokio::join!(status(a_http), status(b_http));
                if let (Some(a), Some(b)) = (a, b) {
                    n.fetch_add(1, Ordering::SeqCst);
                    if is_active(&a) && is_active(&b) {
                        v.fetch_add(1, Ordering::SeqCst);
                    }
                }
                sleep(Duration::from_millis(30)).await;
            }
        });
        Self {
            stop,
            violations,
            samples,
            handle,
        }
    }

    async fn finish(self) -> (u32, u32) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handle.await;
        (
            self.violations.load(Ordering::SeqCst),
            self.samples.load(Ordering::SeqCst),
        )
    }
}

/// A node that is not active must refuse every write, including the device write endpoint.
async fn assert_passive(api: &Api, n: &Node) {
    for (path, body) in [
        ("/api/v1/tags/1/write", json!({"value": 1.0})),
        (
            "/api/v1/modbus-devices",
            json!({"id": "nope", "name": "x", "ip": "127.0.0.1", "registers": []}),
        ),
    ] {
        let (status, v, role) = api.post(n, path, body).await.expect("passive node answers");
        assert_eq!(
            status, 503,
            "{}: POST {path} must be refused, got {status} {v}",
            n.name
        );
        assert_eq!(v["code"], "standby_read_only");
        assert_eq!(role.as_deref(), Some("standby"));
    }
    let (status, _) = api.get(n, "/api/v1/modbus-devices").await.unwrap();
    assert_eq!(status, 200, "{} still serves reads", n.name);
}

fn device_json(id: &str) -> Value {
    json!({
        "id": id, "name": format!("Device {id}"), "ip": "127.0.0.1", "port": 1,
        "interval_ms": 1000,
        "registers": [{"name": "temp", "address": 0, "register_type": "float32"}]
    })
}

async fn device_ids(api: &Api, n: &Node) -> Option<Vec<String>> {
    let (s, v) = api.get(n, "/api/v1/modbus-devices").await?;
    (s == 200).then(|| {
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|d| d["id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    })
}

async fn poller_ids(api: &Api, n: &Node) -> Vec<String> {
    match api.get(n, "/api/v1/modbus-devices/status").await {
        Some((200, v)) => v
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|d| d["device_id"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        _ => vec![],
    }
}

/// The witness alarms (`ha:witness`) of a node: (open, cleared).
async fn witness_alarms(api: &Api, n: &Node) -> Option<(usize, usize)> {
    let (200, Value::Array(all)) = api.get(n, "/api/v1/alarms?limit=500").await? else {
        return None;
    };
    let mine: Vec<&Value> = all
        .iter()
        .filter(|a| a["source_key"] == "ha:witness")
        .collect();
    let open = mine.iter().filter(|a| a["resolved_at"].is_null()).count();
    Some((open, mine.len() - open))
}

/// The cached value of internal tag `key` on node `n` (`GET /api/v1/live`).
async fn internal_value(api: &Api, n: &Node, key: &str) -> Option<f64> {
    let (_, live) = api.get(n, "/api/v1/live").await?;
    live["devices"]
        .as_array()?
        .iter()
        .find(|d| d["device_id"] == "internal")?["metrics"][key]
        .as_f64()
}

fn measured(line: String) {
    println!("MEASURED {line}");
}

// ───────────────────────────── the lifecycle ─────────────────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn config_data_failover_rejoin_and_switchover() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut a = Node::new(root.path(), "node-a", "primary", String::new());
    let mut b = Node::new(
        root.path(),
        "node-b",
        "standby",
        format!("127.0.0.1:{}", a.ha),
    );
    a.peer = format!("127.0.0.1:{}", b.ha);

    // ── start the pair ──
    seed_admin(&a.db()).await;
    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    let first = wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    assert_eq!(first["epoch"], 1);
    assert!(first["failover_ts"].is_null());

    let (status, _, _) = api
        .post(&a, "/api/v1/modbus-devices", device_json("plc1"))
        .await
        .unwrap();
    assert!(
        (200..300).contains(&status),
        "create device on the primary: {status}"
    );
    assert!(
        poller_ids(&api, &a).await.contains(&"plc1".to_string()),
        "the primary polls"
    );

    b.start();
    wait_up(&b).await;
    let sb = wait_streaming(&api, &b).await;
    assert_eq!(sb["epoch"], 1);
    assert_eq!(sb["active"], false);
    // The session cookie of the primary works on the standby: users and the signing secret are shared.
    assert_eq!(
        device_ids(&api, &b).await.unwrap(),
        vec!["plc1"],
        "the first full sync copied the device"
    );
    assert!(
        poller_ids(&api, &b).await.is_empty(),
        "the standby does not poll devices"
    );
    assert_passive(&api, &b).await;
    wait_same(
        &a,
        &b,
        "the standby to match the primary after the first sync",
    )
    .await;

    // ── config change on the primary shows up on the standby ──
    let t = Instant::now();
    let (s, _, _) = api
        .post(&a, "/api/v1/modbus-devices", device_json("plc2"))
        .await
        .unwrap();
    assert!((200..300).contains(&s));
    wait_until("plc2 on the standby", Duration::from_secs(10), || async {
        device_ids(&api, &b)
            .await
            .filter(|d| d.contains(&"plc2".to_string()))
    })
    .await;
    measured(format!(
        "config change visible on the standby after {} ms",
        t.elapsed().as_millis()
    ));
    let (s, _) = api
        .call(
            reqwest::Method::DELETE,
            &a,
            "/api/v1/modbus-devices/plc2",
            None,
        )
        .await
        .map(|(s, v, _)| (s, v))
        .unwrap();
    assert!((200..300).contains(&s), "delete device: {s}");
    wait_until(
        "plc2 deleted on the standby",
        Duration::from_secs(10),
        || async {
            device_ids(&api, &b)
                .await
                .filter(|d| !d.contains(&"plc2".to_string()))
        },
    )
    .await;

    // ── telemetry and alarms replicate ──
    {
        let rt_db = a.db();
        let rows: Vec<(String, i64, String, f64)> = (0..3000)
            .map(|i| ("plc1".into(), 1_000 + i, "temp".into(), i as f64))
            .collect();
        let storage = voltrus::storage::Storage::new(rt_db.to_str().unwrap()).unwrap();
        storage.insert_batch(&rows).await.unwrap();
        storage
            .create_alarm_with_type("temp", "critical", 99.0, 90.0, "temp too high", 0.0, "high")
            .await
            .unwrap();
    }
    wait_until(
        "telemetry and the alarm on the standby",
        Duration::from_secs(15),
        || async {
            let n = scalar(
                &b.db(),
                "SELECT COUNT(*) FROM telemetry WHERE device_id = 'plc1'",
            )?;
            let al = scalar(&b.db(), "SELECT COUNT(*) FROM alarms")?;
            (n == 3000 && al == 1).then_some(())
        },
    )
    .await;
    assert!(
        scalar(
            &b.db(),
            "SELECT COUNT(*) FROM audit_log WHERE action LIKE '%modbus_device%'"
        )
        .unwrap_or(0)
            >= 1,
        "the audit stream replicates"
    );

    // ── an internal tag: written on the primary, replicated, shown by the standby ──
    let (s, created, _) = api
        .post(
            &a,
            "/api/v1/data-sources",
            json!({"key": "line_oee", "name": "Line OEE", "unit": "%", "source_type": "internal"}),
        )
        .await
        .unwrap();
    assert!(
        (200..300).contains(&s),
        "create internal tag: {s} {created}"
    );
    let oee_id = created["id"].as_i64().unwrap();
    let (s, _, _) = api
        .call(
            reqwest::Method::PATCH,
            &a,
            &format!("/api/v1/data-sources/{oee_id}/write-policy"),
            Some(json!({"writable": true, "write_min": 0, "write_max": 100})),
        )
        .await
        .unwrap();
    assert!((200..300).contains(&s), "write policy: {s}");
    let (s, w, _) = api
        .post(
            &a,
            &format!("/api/v1/tags/{oee_id}/write"),
            json!({"value": 87.5}),
        )
        .await
        .unwrap();
    assert!((200..300).contains(&s), "write the internal tag: {s} {w}");
    wait_until(
        "the internal value on the primary",
        Duration::from_secs(10),
        || async { (internal_value(&api, &a, "line_oee").await == Some(87.5)).then_some(()) },
    )
    .await;
    wait_until(
        "the internal value on the standby",
        Duration::from_secs(15),
        || async { (internal_value(&api, &b, "line_oee").await == Some(87.5)).then_some(()) },
    )
    .await;

    wait_same(&a, &b, "databases to match").await;

    // ── no dual-active moment from here on ──
    let monitor = DualActiveMonitor::start(api.clone(), a.http, b.http);

    // ── kill -9 the primary under write load: failover time and data-loss window ──
    let writer = Writer::start(a.db(), "loss1");
    sleep(Duration::from_millis(1500)).await;
    wait_same_prefix_caught_up(&a, &b).await;
    let t_kill = Instant::now();
    a.kill();
    let at_kill = writer.committed();
    let promoted = wait_role(&api, &b, "primary", Duration::from_secs(20)).await;
    let failover_ms = t_kill.elapsed().as_millis();
    wait_until(
        "writes accepted on the new primary",
        Duration::from_secs(20),
        || async {
            let (s, _, _) = api
                .post(&b, "/api/v1/modbus-devices", device_json("plc3"))
                .await?;
            (s < 300).then_some(())
        },
    )
    .await;
    let writable_ms = t_kill.elapsed().as_millis();
    let tail = writer.stop();
    let replicated = scalar(
        &b.db(),
        "SELECT COALESCE(MAX(value), 0) FROM telemetry WHERE device_id = 'loss1'",
    )
    .unwrap();
    let lost = at_kill - replicated;
    measured(format!(
        "kill -9 primary: standby active after {failover_ms} ms, accepting writes after {writable_ms} ms (failover_after_ms={})",
        promoted["failover_after_ms"]
    ));
    measured(format!(
        "data loss at kill -9 (writes every 2 ms): {at_kill} rows committed, {replicated} replicated, {lost} lost = about {} ms of writes (sync_interval 50 ms); rows written after the kill: {}",
        lost * 2,
        tail - at_kill
    ));
    assert!(failover_ms < 6000, "failover took {failover_ms} ms");
    assert!(
        lost <= 150,
        "lost {lost} rows, more than the replication window allows"
    );
    assert_eq!(promoted["epoch"], 2, "a new term");
    assert_eq!(
        promoted["failover_reason"]
            .as_str()
            .map(|r| r.contains("no answer")),
        Some(true)
    );
    assert!(
        poller_ids(&api, &b).await.contains(&"plc1".to_string()),
        "the new primary started the device pollers"
    );
    // The internal tag keeps its value across the takeover, and the new primary writes it.
    assert_eq!(
        internal_value(&api, &b, "line_oee").await,
        Some(87.5),
        "the internal tag's value survives the takeover"
    );
    let (s, w, _) = api
        .post(
            &b,
            &format!("/api/v1/tags/{oee_id}/write"),
            json!({"value": 91.0}),
        )
        .await
        .unwrap();
    assert!(
        (200..300).contains(&s),
        "write the internal tag on the new primary: {s} {w}"
    );
    wait_until(
        "the new internal value on the new primary",
        Duration::from_secs(10),
        || async { (internal_value(&api, &b, "line_oee").await == Some(91.0)).then_some(()) },
    )
    .await;
    assert!(
        device_ids(&api, &b)
            .await
            .unwrap()
            .contains(&"plc1".to_string()),
        "config survived"
    );
    assert_eq!(
        scalar(
            &b.db(),
            "SELECT COUNT(*) FROM telemetry WHERE device_id = 'plc1'"
        ),
        Some(3000),
        "history survived"
    );

    // ── the old primary comes back and must not be active ──
    a.start();
    let first = wait_up(&a).await;
    assert_eq!(
        first.as_deref(),
        Some("standby"),
        "a restarted old primary must come up passive, not resume"
    );
    let sa = wait_streaming(&api, &a).await;
    assert_passive(&api, &a).await;
    assert_eq!(sa["epoch"], 2);
    assert!(
        poller_ids(&api, &a).await.is_empty(),
        "the old primary stopped polling"
    );
    wait_same(
        &a,
        &b,
        "the old primary to take a full sync from the new one",
    )
    .await;
    assert_eq!(
        scalar(
            &a.db(),
            "SELECT COALESCE(MAX(value), 0) FROM telemetry WHERE device_id = 'loss1'"
        ),
        Some(replicated),
        "the rows the new primary never received are not kept on the old one"
    );

    // ── force-sync really resyncs ──
    exec(&a.db(), "DELETE FROM modbus_devices");
    sleep(Duration::from_millis(600)).await;
    assert_eq!(
        scalar(&a.db(), "SELECT COUNT(*) FROM modbus_devices"),
        Some(0),
        "incremental sync does not repair a tampered standby"
    );
    let (s, v, _) = api
        .post(&b, "/api/v1/ha/force-sync?wait_secs=30", json!({}))
        .await
        .unwrap();
    assert_eq!(s, 200, "force-sync: {v}");
    assert_eq!(v["status"], "synced");
    assert!(
        v["report"]["rows"].as_u64().unwrap() > 3000,
        "the full sync sent the data: {v}"
    );
    assert!(
        scalar(&a.db(), "SELECT COUNT(*) FROM modbus_devices").unwrap() >= 1,
        "force-sync restored the standby"
    );
    wait_same(&a, &b, "after force-sync").await;
    // A standby asks its primary: same result.
    exec(&a.db(), "DELETE FROM modbus_devices");
    let (s, v, _) = api
        .post(&a, "/api/v1/ha/force-sync?wait_secs=30", json!({}))
        .await
        .unwrap();
    assert_eq!(s, 200, "force-sync from the standby: {v}");
    wait_same(&a, &b, "after force-sync requested by the standby").await;
    wait_streaming(&api, &a).await;

    // ── controlled switchover from the primary: nothing is lost, no full sync ──
    {
        let rows: Vec<(String, i64, String, f64)> = (0..500)
            .map(|i| ("sw".into(), 9_000 + i, "m".into(), i as f64))
            .collect();
        let storage = voltrus::storage::Storage::new(b.db().to_str().unwrap()).unwrap();
        storage.insert_batch(&rows).await.unwrap();
    }
    let mark = a.log_len();
    let t = Instant::now();
    let (s, v, _) = api
        .post(&b, "/api/v1/ha/force-failover?wait_secs=30", json!({}))
        .await
        .unwrap();
    assert_eq!(s, 200, "switchover: {v}");
    assert_eq!(v["status"], "failover_complete");
    assert_eq!(v["new_role"], "standby");
    measured(format!(
        "controlled switchover (primary asked): {} ms, reported {} ms",
        t.elapsed().as_millis(),
        v["duration_ms"]
    ));
    let pa = wait_role(&api, &a, "primary", Duration::from_secs(20)).await;
    assert_eq!(pa["epoch"], 3);
    assert_eq!(
        scalar(
            &a.db(),
            "SELECT COUNT(*) FROM telemetry WHERE device_id = 'sw'"
        ),
        Some(500),
        "nothing lost in a controlled switchover"
    );
    let sb = wait_streaming(&api, &b).await;
    assert_eq!(sb["epoch"], 3);
    assert_passive(&api, &b).await;
    assert!(poller_ids(&api, &b).await.is_empty() && !poller_ids(&api, &a).await.is_empty());
    let b_log = b.log();
    assert!(
        b_log.contains("incremental sync from change"),
        "the old primary follows incrementally"
    );
    assert!(
        !a.log()[mark..].contains("full sync started")
            && !b
                .log()
                .rsplit("handed the primary role over")
                .next()
                .unwrap_or("")
                .contains("full sync started"),
        "no full sync after a clean switchover"
    );
    wait_same(&a, &b, "after the switchover").await;

    // ── and back, requested on the standby ──
    let t = Instant::now();
    let (s, v, _) = api
        .post(&b, "/api/v1/ha/force-failover?wait_secs=30", json!({}))
        .await
        .unwrap();
    assert_eq!(s, 200, "switchover requested by the standby: {v}");
    assert_eq!(v["new_role"], "primary");
    measured(format!(
        "controlled switchover (standby asked): {} ms",
        t.elapsed().as_millis()
    ));
    wait_role(&api, &b, "primary", Duration::from_secs(10)).await;
    wait_role(&api, &a, "standby", Duration::from_secs(10)).await;
    wait_streaming(&api, &a).await;

    let (violations, samples) = monitor.finish().await;
    measured(format!("dual-active samples: {violations} of {samples}"));
    assert!(samples > 100, "the monitor ran ({samples} samples)");
    assert_eq!(violations, 0, "two nodes reported active at the same time");
}

/// The standby holds everything the primary committed so far (the primary keeps writing).
async fn wait_same_prefix_caught_up(a: &Node, b: &Node) {
    wait_until(
        "the standby to be caught up",
        Duration::from_secs(10),
        || async {
            let pa = scalar(
                &a.db(),
                "SELECT COALESCE(MAX(value), 0) FROM telemetry WHERE device_id = 'loss1'",
            )?;
            let pb = scalar(
                &b.db(),
                "SELECT COALESCE(MAX(value), 0) FROM telemetry WHERE device_id = 'loss1'",
            )?;
            (pa - pb < 60 && pb > 0).then_some(())
        },
    )
    .await
}

// ───────────────────────────── the witness ─────────────────────────────

/// A TCP forwarder we can cut.
struct Proxy {
    port: u16,
    blocked: Arc<AtomicBool>,
    conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    accept: JoinHandle<()>,
}

impl Proxy {
    async fn start(upstream: String) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let blocked = Arc::new(AtomicBool::new(false));
        let conns: Arc<Mutex<Vec<tokio::task::AbortHandle>>> = Arc::default();
        let (bl, cs) = (blocked.clone(), conns.clone());
        let accept = tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    continue;
                };
                if bl.load(Ordering::SeqCst) {
                    continue; // dropped: the dialer sees a reset
                }
                let up = upstream.clone();
                let h = tokio::spawn(async move {
                    if let Ok(mut server) = TcpStream::connect(up).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    }
                });
                cs.lock().unwrap().push(h.abort_handle());
            }
        });
        Proxy {
            port,
            blocked,
            conns,
            accept,
        }
    }

    fn block(&self) {
        self.blocked.store(true, Ordering::SeqCst);
        for h in self.conns.lock().unwrap().drain(..) {
            h.abort();
        }
    }

    fn unblock(&self) {
        self.blocked.store(false, Ordering::SeqCst);
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.accept.abort();
        for h in self.conns.lock().unwrap().drain(..) {
            h.abort();
        }
    }
}

/// A TCP forwarder that can turn into a black hole: once stalled, new connections
/// are accepted and read, but nothing is forwarded and nothing answers, as when
/// packets are dropped on the way (no reset, the dialer only times out).
struct StallProxy {
    port: u16,
    stalled: Arc<AtomicBool>,
    accept: JoinHandle<()>,
}

impl StallProxy {
    async fn start(upstream: String) -> StallProxy {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let stalled = Arc::new(AtomicBool::new(false));
        let st = stalled.clone();
        let accept = tokio::spawn(async move {
            loop {
                let Ok((mut client, _)) = listener.accept().await else {
                    continue;
                };
                let up = upstream.clone();
                let stall = st.load(Ordering::SeqCst);
                tokio::spawn(async move {
                    if stall {
                        let mut sink = tokio::io::sink();
                        let _ = tokio::io::copy(&mut client, &mut sink).await;
                    } else if let Ok(mut server) = TcpStream::connect(up).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    }
                });
            }
        });
        StallProxy {
            port,
            stalled,
            accept,
        }
    }

    fn stall(&self) {
        self.stalled.store(true, Ordering::SeqCst);
    }
}

impl Drop for StallProxy {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

// ───────────────────── a field device that sees who writes ─────────────────────

/// A Modbus TCP device. It answers reads with zeros and records every write with
/// the node process that sent it, found from the client socket through `/proc`
/// (both nodes connect from 127.0.0.1, so the address cannot tell them apart).
/// This is what the device sees, not what the nodes report about themselves.
struct FakeDevice {
    port: u16,
    /// Every write: when it arrived and which node sent it.
    writes: Arc<Mutex<Vec<(Instant, &'static str)>>>,
    accept: JoinHandle<()>,
}

/// The node process (by pid) that owns the client end of a connection from
/// `127.0.0.1:client_port` to `127.0.0.1:device_port`.
fn socket_owner(client_port: u16, device_port: u16, nodes: &[(u32, &'static str)]) -> &'static str {
    let Ok(table) = std::fs::read_to_string("/proc/net/tcp") else {
        return "?";
    };
    let local = format!("0100007F:{client_port:04X}");
    let remote = format!("0100007F:{device_port:04X}");
    let Some(inode) = table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() > 9 && f[1] == local && f[2] == remote).then(|| f[9].to_string())
    }) else {
        return "?";
    };
    let target = format!("socket:[{inode}]");
    for (pid, name) in nodes {
        let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if std::fs::read_link(fd.path()).is_ok_and(|l| l.to_string_lossy() == target) {
                return name;
            }
        }
    }
    "?"
}

impl FakeDevice {
    async fn start(nodes: Arc<Mutex<Vec<(u32, &'static str)>>>) -> FakeDevice {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let writes: Arc<Mutex<Vec<(Instant, &'static str)>>> = Arc::default();
        let w = writes.clone();
        let accept = tokio::spawn(async move {
            loop {
                let Ok((mut conn, peer)) = listener.accept().await else {
                    continue;
                };
                let known = nodes.lock().unwrap().clone();
                let who = socket_owner(peer.port(), port, &known);
                let w = w.clone();
                tokio::spawn(async move {
                    let mut head = [0u8; 7];
                    while conn.read_exact(&mut head).await.is_ok() {
                        let len = u16::from_be_bytes([head[4], head[5]]) as usize;
                        if !(2..=260).contains(&len) {
                            return;
                        }
                        let mut pdu = vec![0u8; len - 1];
                        if conn.read_exact(&mut pdu).await.is_err() {
                            return;
                        }
                        let qty = |p: &[u8]| u16::from_be_bytes([p[3], p[4]]) as usize;
                        let reply: Vec<u8> = match pdu[0] {
                            1 | 2 if pdu.len() >= 5 => {
                                let n = qty(&pdu).div_ceil(8);
                                [vec![pdu[0], n as u8], vec![0; n]].concat()
                            }
                            3 | 4 if pdu.len() >= 5 => {
                                let n = qty(&pdu) * 2;
                                [vec![pdu[0], n as u8], vec![0; n]].concat()
                            }
                            5 | 6 if pdu.len() >= 5 => {
                                w.lock().unwrap().push((Instant::now(), who));
                                pdu[..5].to_vec()
                            }
                            15 | 16 if pdu.len() >= 5 => {
                                w.lock().unwrap().push((Instant::now(), who));
                                pdu[..5].to_vec()
                            }
                            fc => vec![fc | 0x80, 1],
                        };
                        let mut frame = head[..4].to_vec();
                        frame.extend_from_slice(&((reply.len() + 1) as u16).to_be_bytes());
                        frame.push(head[6]);
                        frame.extend_from_slice(&reply);
                        if conn.write_all(&frame).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        FakeDevice {
            port,
            writes,
            accept,
        }
    }

    fn writes(&self) -> Vec<(Instant, &'static str)> {
        self.writes.lock().unwrap().clone()
    }
}

impl Drop for FakeDevice {
    fn drop(&mut self) {
        self.accept.abort();
    }
}

/// Like an operator station or a flow on each node: a tag write to each node
/// every 25 ms. A node that is not active refuses it (503); an active node queues
/// it and its command queue writes it to the device. Returns, per node, how many
/// requests got which HTTP status (0: no answer within 500 ms).
fn write_to_both(
    api: Api,
    nodes: [u16; 2],
    tag: i64,
    stop: Arc<AtomicBool>,
) -> JoinHandle<[std::collections::BTreeMap<u16, usize>; 2]> {
    tokio::spawn(async move {
        let mut i = 0u32;
        let mut statuses: [std::collections::BTreeMap<u16, usize>; 2] = Default::default();
        while !stop.load(Ordering::SeqCst) {
            i += 1;
            let send = |port: u16| {
                let api = api.clone();
                async move {
                    api.http
                        .post(format!("http://127.0.0.1:{port}/api/v1/tags/{tag}/write"))
                        .header("Cookie", &api.cookie)
                        .json(&json!({"value": i % 1000}))
                        .timeout(Duration::from_millis(500))
                        .send()
                        .await
                        .map_or(0, |r| r.status().as_u16())
                }
            };
            let (sa, sb) = tokio::join!(send(nodes[0]), send(nodes[1]));
            *statuses[0].entry(sa).or_default() += 1;
            *statuses[1].entry(sb).or_default() += 1;
            sleep(Duration::from_millis(25)).await;
        }
        statuses
    })
}

/// What the device saw: writes per node, the writes of `first` after the first
/// write of `second`, and how often the writer changed.
fn write_report(
    writes: &[(Instant, &'static str)],
    first: &str,
    second: &str,
) -> (usize, usize, usize, usize, usize) {
    let of = |n: &str| writes.iter().filter(|(_, w)| *w == n).count();
    let unknown = writes
        .iter()
        .filter(|(_, w)| *w != first && *w != second)
        .count();
    let second_from = writes.iter().position(|(_, w)| *w == second);
    let late = second_from.map_or(0, |i| {
        writes[i..].iter().filter(|(_, w)| *w == first).count()
    });
    let switches = writes.windows(2).filter(|p| p[0].1 != p[1].1).count();
    (of(first), of(second), unknown, late, switches)
}

/// The primary is cut off from everything (pair link and arbiter) by a black
/// hole, with the longest renewal attempt the config allows for a 1 s lease:
/// it must stop acting when its lease ends on its own clock, not when the
/// stuck renewal finally times out, because the arbiter lets the standby take
/// the lease right after it ends. Two active nodes at once is the failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_isolated_primary_stops_at_its_lease_end_even_while_a_renewal_hangs() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let wport = free_port();
    let l = TcpListener::bind(("127.0.0.1", wport)).await.unwrap();
    let arbiter = tokio::spawn(voltrus_enterprise::ha::witness::run_arbiter_on(
        l,
        SECRET,
        root.path().join("witness.json"),
    ));

    let mut a = Node::new(root.path(), "node-a", "primary", String::new());
    let mut b = Node::new(root.path(), "node-b", "standby", String::new());
    let proxy_to_b = Proxy::start(format!("127.0.0.1:{}", b.ha)).await;
    let proxy_to_a = Proxy::start(format!("127.0.0.1:{}", a.ha)).await;
    let a_to_arbiter = StallProxy::start(format!("127.0.0.1:{wport}")).await;
    a.peer = format!("127.0.0.1:{}", proxy_to_b.port);
    b.peer = format!("127.0.0.1:{}", proxy_to_a.port);
    a.witness = Some(format!("127.0.0.1:{}", a_to_arbiter.port));
    b.witness = Some(format!("127.0.0.1:{wport}"));
    // Each renewal attempt may block for 2 x 3000 ms, far past the 1 s lease.
    a.witness_timeout_ms = 3000;

    // A field device both nodes can write to (grid review H2, recommendation 3).
    let pids: Arc<Mutex<Vec<(u32, &'static str)>>> = Arc::default();
    let device = FakeDevice::start(pids.clone()).await;

    seed_admin(&a.db()).await;
    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    b.start();
    wait_up(&b).await;
    wait_streaming(&api, &b).await;
    pids.lock()
        .unwrap()
        .extend([(a.pid(), "node-a"), (b.pid(), "node-b")]);

    // A writable setpoint on the device, configured on the primary.
    let mut plc = device_json("plc");
    plc["port"] = json!(device.port);
    plc["registers"] = json!([{"name": "sp", "address": 0, "register_type": "uint16", "register_area": "holding"}]);
    let (s, v, _) = api.post(&a, "/api/v1/modbus-devices", plc).await.unwrap();
    assert!(s == 200 || s == 201, "create the device: {s} {v}");
    let (s, v, _) = api
        .post(
            &a,
            "/api/v1/data-sources",
            json!({"key": "sp", "name": "sp", "source_type": "modbus", "device_id": "plc"}),
        )
        .await
        .unwrap();
    assert_eq!(s, 201, "create the tag: {v}");
    let tag = v["id"].as_i64().unwrap();
    let (s, v, _) = api
        .call(
            reqwest::Method::PATCH,
            &a,
            &format!("/api/v1/data-sources/{tag}/write-policy"),
            Some(json!({"writable": true})),
        )
        .await
        .unwrap();
    assert_eq!(s, 200, "make the tag writable: {v}");
    wait_until(
        "the writable tag on the standby",
        Duration::from_secs(10),
        || async {
            (scalar(
                &b.db(),
                "SELECT COUNT(*) FROM data_sources WHERE writable != 0",
            )? == 1)
                .then_some(())
        },
    )
    .await;
    let stop_writes = Arc::new(AtomicBool::new(false));
    let writer = write_to_both(api.clone(), [a.http, b.http], tag, stop_writes.clone());
    wait_until(
        "the primary writes to the device",
        Duration::from_secs(15),
        || async {
            device
                .writes()
                .iter()
                .any(|(_, w)| *w == "node-a")
                .then_some(())
        },
    )
    .await;

    let monitor = DualActiveMonitor::start(api.clone(), a.http, b.http);
    sleep(Duration::from_secs(2)).await;

    let t = Instant::now();
    a_to_arbiter.stall();
    proxy_to_b.block();
    proxy_to_a.block();
    let fenced = wait_role(&api, &a, "fenced", Duration::from_secs(30)).await;
    let a_stopped = t.elapsed();
    let promoted = wait_role(&api, &b, "primary", Duration::from_secs(30)).await;
    let b_started = t.elapsed();
    assert_eq!(fenced["active"], false);
    assert_eq!(promoted["active"], true);
    wait_until(
        "the new primary writes to the device",
        Duration::from_secs(15),
        || async {
            device
                .writes()
                .iter()
                .any(|(_, w)| *w == "node-b")
                .then_some(())
        },
    )
    .await;
    sleep(Duration::from_secs(2)).await;
    stop_writes.store(true, Ordering::SeqCst);
    let [http_a, http_b] = writer.await.unwrap();
    measured(format!(
        "tag writes offered (HTTP status: count): node-a {http_a:?}, node-b {http_b:?}"
    ));
    let (violations, samples) = monitor.finish().await;
    measured(format!(
        "isolated primary (black hole, witness timeout 3000 ms, lease 1 s): stopped after {} ms, standby active after {} ms, dual-active samples {violations} of {samples}",
        a_stopped.as_millis(),
        b_started.as_millis()
    ));
    let writes = device.writes();
    let (from_a, from_b, unknown, a_after_b, switches) = write_report(&writes, "node-a", "node-b");
    let a_after_cut = writes
        .iter()
        .filter(|(at, w)| *at >= t && *w == "node-a")
        .count();
    let last_a = writes
        .iter()
        .rev()
        .find(|(_, w)| *w == "node-a")
        .map(|(at, _)| at.saturating_duration_since(t).as_millis());
    let first_b = writes
        .iter()
        .find(|(_, w)| *w == "node-b")
        .map(|(at, _)| at.saturating_duration_since(t).as_millis());
    measured(format!(
        "device-side writes in the isolated-primary scenario: node-a {from_a} ({a_after_cut} after the cut, last at {last_a:?} ms), node-b {from_b} (first at {first_b:?} ms after the cut), unattributed {unknown}, node-a writes after node-b's first {a_after_b}, writer changes {switches}"
    ));
    assert!(samples > 30);
    assert_eq!(
        violations, 0,
        "the isolated primary still acted after the standby took over"
    );
    assert!(
        from_a > 0 && from_b > 0,
        "both nodes wrote in turn: {from_a} / {from_b}"
    );
    assert_eq!(unknown, 0, "every write is attributed to a node");
    assert_eq!(
        a_after_b, 0,
        "the device saw the isolated primary write after the standby had started writing"
    );
    assert_eq!(
        switches, 1,
        "one hand-over from node-a to node-b, no interleaving"
    );
    arbiter.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_partition_never_produces_two_primaries_with_an_arbiter() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();

    // The arbiter runs in this process.
    let wport = free_port();
    let state = root.path().join("witness.json");
    // Binds, then returns the running arbiter's handle (to abort it), not its result.
    async fn start_arbiter(wport: u16, state: PathBuf) -> JoinHandle<anyhow::Result<()>> {
        let l = TcpListener::bind(("127.0.0.1", wport)).await.unwrap();
        tokio::spawn(voltrus_enterprise::ha::witness::run_arbiter_on(
            l, SECRET, state,
        ))
    }
    let arbiter = start_arbiter(wport, state.clone()).await;

    let mut a = Node::new(root.path(), "node-a", "primary", String::new());
    let mut b = Node::new(root.path(), "node-b", "standby", String::new());
    let proxy_to_b = Proxy::start(format!("127.0.0.1:{}", b.ha)).await; // A dials this
    let proxy_to_a = Proxy::start(format!("127.0.0.1:{}", a.ha)).await; // B dials this
    a.peer = format!("127.0.0.1:{}", proxy_to_b.port);
    b.peer = format!("127.0.0.1:{}", proxy_to_a.port);
    for n in [&mut a, &mut b] {
        n.witness = Some(format!("127.0.0.1:{wport}"));
    }

    seed_admin(&a.db()).await;
    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    let pa = wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    assert_eq!(
        pa["epoch"], 2,
        "the arbiter hands out the epoch: the first term is its second grant here"
    );
    assert_eq!(pa["witness"]["kind"], "arbiter");
    b.start();
    wait_up(&b).await;
    wait_streaming(&api, &b).await;
    let monitor = DualActiveMonitor::start(api.clone(), a.http, b.http);

    // 1. The link between the nodes is cut; both can still reach the arbiter.
    proxy_to_b.block();
    proxy_to_a.block();
    sleep(Duration::from_secs(5)).await; // well past the 1 s failover time
    let sa = api.status(&a).await.unwrap();
    let sb = api.status(&b).await.unwrap();
    assert_eq!(role_of(&sa), "primary", "the primary keeps its lease: {sa}");
    assert_eq!(
        role_of(&sb),
        "standby",
        "the standby must not take over while the lease is held: {sb}"
    );
    assert!(
        sb["promotion_blocked"]
            .as_str()
            .is_some_and(|m| m.contains("lease")),
        "it says why: {}",
        sb["promotion_blocked"]
    );
    assert_eq!(sa["epoch"], sb["epoch"], "no new term was started");
    measured("partition with both nodes reaching the arbiter: standby stayed standby for 5 s (failover time 1 s)".into());

    // The link heals.
    proxy_to_b.unblock();
    proxy_to_a.unblock();
    let healed = wait_streaming(&api, &b).await;
    assert!(
        healed["promotion_blocked"].is_null(),
        "the stale warning is cleared once the primary answers"
    );

    // 2. The primary loses the arbiter: it fences itself. Nobody else may act either.
    assert_eq!(
        witness_alarms(&api, &a).await,
        Some((0, 0)),
        "no alarm while the arbiter answers"
    );
    let t_lost = Instant::now();
    arbiter.abort();
    let fenced = wait_role(&api, &a, "fenced", Duration::from_secs(15)).await;
    assert_eq!(fenced["active"], false);
    // It says so with a system alarm (grid review H3).
    wait_until(
        "the witness alarm on the fenced node",
        Duration::from_secs(10),
        || async {
            witness_alarms(&api, &a)
                .await
                .filter(|(open, _)| *open == 1)
        },
    )
    .await;
    measured(format!(
        "arbiter lost: witness alarm open on the primary {} ms after the arbiter stopped",
        t_lost.elapsed().as_millis()
    ));
    let alarm = match api.get(&a, "/api/v1/alarms?limit=500").await {
        Some((200, Value::Array(all))) => all
            .into_iter()
            .find(|x| x["source_key"] == "ha:witness")
            .unwrap(),
        other => panic!("alarm list: {other:?}"),
    };
    assert_eq!(alarm["severity"], "critical");
    assert!(
        alarm["message"].as_str().unwrap().contains("node-a"),
        "{alarm}"
    );
    sleep(Duration::from_secs(3)).await;
    let sb = api.status(&b).await.unwrap();
    assert_eq!(role_of(&sb), "standby", "no arbiter, no takeover: {sb}");
    assert_passive(&api, &a).await;
    let arbiter = start_arbiter(wport, state.clone()).await;
    let back = wait_role(&api, &a, "primary", Duration::from_secs(40)).await;
    assert_eq!(back["epoch"], pa["epoch"], "the same term resumes");
    wait_until(
        "the witness alarm cleared",
        Duration::from_secs(10),
        || async { witness_alarms(&api, &a).await.filter(|c| *c == (0, 1)) },
    )
    .await;
    wait_streaming(&api, &b).await;

    // 3. The primary dies for real: once its lease ran out the standby takes over.
    let t = Instant::now();
    a.kill();
    let promoted = wait_role(&api, &b, "primary", Duration::from_secs(30)).await;
    measured(format!(
        "kill -9 primary with an arbiter: standby active after {} ms",
        t.elapsed().as_millis()
    ));
    assert!(promoted["epoch"].as_u64().unwrap() > pa["epoch"].as_u64().unwrap());

    // 4. The old primary returns: it asks the arbiter, is told the lease is B's, and follows.
    a.start();
    let first = wait_up(&a).await;
    assert_eq!(
        first.as_deref(),
        Some("standby"),
        "a restarted old primary must come up passive"
    );
    wait_streaming(&api, &a).await;

    let (violations, samples) = monitor.finish().await;
    measured(format!(
        "dual-active samples with an arbiter: {violations} of {samples}"
    ));
    assert!(samples > 100);
    assert_eq!(violations, 0, "two nodes reported active at the same time");
    arbiter.abort();
}

// ─────────────────── a node with HA off is the node it always was ───────────────────

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_node_with_ha_disabled_behaves_as_before() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut n = Node::new(root.path(), "solo", "primary", "127.0.0.1:1".into());
    n.ha_enabled = false;
    n.extra_yaml = "devices:\n  - id: \"boot_dev\"\n    ip: \"127.0.0.1\"\n    port: 1\n    unit_id: 1\n    interval_ms: 1000\n    endianness: \"big\"\n    registers:\n      - name: \"v\"\n        address: 0\n        type: \"float32\"\n".into();

    // The database was used by a pair before: triggers and a change log exist.
    seed_admin(&n.db()).await;
    {
        let c = Connection::open(n.db()).unwrap();
        voltrus_enterprise::ha::store::init_schema(&c).unwrap();
        voltrus_enterprise::ha::store::install_triggers(&c).unwrap();
        c.execute(
            "INSERT INTO settings (key, value) VALUES ('probe', '1')",
            [],
        )
        .unwrap();
        assert!(
            voltrus_enterprise::ha::store::max_seq(&c).unwrap() > 0,
            "the capture was active"
        );
    }

    n.start();
    wait_up(&n).await;
    let api = Api::login(&n).await;

    // The boot path started the pollers, exactly as the open core does.
    assert!(
        poller_ids(&api, &n).await.contains(&"boot_dev".to_string()),
        "boot starts the configured devices"
    );

    // HA off: no capture triggers, no change log, no guard. (`ha_node`, the node's
    // recorded role, stays: it is a single row and keeps the identity if HA is turned on again.)
    let ha_objects = scalar(
        &n.db(),
        "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('ha_changelog', 'ha_guard') OR name LIKE 'ha_trg_%'",
    );
    assert_eq!(
        ha_objects,
        Some(0),
        "the leftovers of an earlier pair are removed"
    );

    // Work as usual, then check nothing grows.
    let (s, _, role) = api
        .post(&n, "/api/v1/modbus-devices", device_json("extra"))
        .await
        .unwrap();
    assert!((200..300).contains(&s), "writes are accepted: {s}");
    assert_eq!(role, None, "no passive marker on a single node");
    let writer = Writer::start(n.db(), "solo");
    sleep(Duration::from_millis(500)).await;
    writer.stop();
    assert_eq!(
        scalar(
            &n.db(),
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('ha_changelog', 'ha_guard') OR name LIKE 'ha_trg_%'"
        ),
        Some(0),
        "no change log appears while the node works"
    );
    let (s, st) = api.get(&n, "/api/v1/ha/status").await.unwrap();
    assert_eq!(s, 200);
    assert_eq!(
        (
            st["enabled"].clone(),
            st["role"].clone(),
            st["active"].clone()
        ),
        (json!(false), json!("primary"), json!(true))
    );
    let (s, v) = api
        .post(&n, "/api/v1/ha/force-failover", json!({}))
        .await
        .map(|(s, v, _)| (s, v))
        .unwrap();
    assert_eq!(s, 400, "no HA, nothing to switch: {v}");
}

/// Grid review H1: a pair without an arbiter witness and with writable tags
/// refuses to start, unless `ha.allow_writes_without_arbiter: true` says the
/// operator accepts that a broken link lets both nodes write. (Pairs with
/// read-only tags start without an arbiter: every other test here does.)
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pair_with_writable_tags_needs_an_arbiter_or_the_opt_out() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut n = Node::new(root.path(), "node-a", "primary", "127.0.0.1:1".into());
    seed_admin(&n.db()).await;
    exec(
        &n.db(),
        "INSERT INTO data_sources (key, name, min_val, max_val, warn_val, crit_val, base_val, source_type, writable)
         VALUES ('pv', 'pv', 0, 1, 0, 0, 0, 'modbus', 0),
                ('breaker_cmd', 'breaker_cmd', 0, 1, 0, 0, 0, 'modbus', 1);",
    );

    n.start();
    let mut child = n.child.take().unwrap();
    let t = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "the node did not stop"
        );
        sleep(Duration::from_millis(100)).await;
    };
    assert!(!status.success(), "it must not start");
    let log = std::fs::read_to_string(n.dir.join("node.log")).unwrap();
    assert!(
        log.contains("hot standby refuses to start: 1 tag(s) are writable (breaker_cmd)"),
        "{log}"
    );
    assert!(
        log.contains("ha.allow_writes_without_arbiter: true"),
        "{log}"
    );

    n.ha_extra = "  allow_writes_without_arbiter: true\n".into();
    n.start();
    assert_eq!(wait_up(&n).await, None, "it starts as the active node");
    let log = std::fs::read_to_string(n.dir.join("node.log")).unwrap();
    assert!(
        log.contains("starting because ha.allow_writes_without_arbiter is set"),
        "{log}"
    );
    n.kill();
}

// ───────────────────────── one licence for the pair ─────────────────────────

/// The licence status the public endpoint reports.
async fn license_of(n: &Node) -> Option<Value> {
    let r = reqwest::Client::new()
        .get(n.url("/api/license/status"))
        .timeout(Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    r.json::<Value>().await.ok()
}

fn licensed(l: &Value) -> bool {
    l["status"] == "Valid" && l["feature_flags"]["ha"] == true
}

/// A node that runs the real licence check, as the machine `machine`.
fn on_machine(n: &mut Node, machine: &str, grace_secs: u64) {
    n.env = vec![
        ("VOLTRUS_TEST_LICENSE", "real".into()),
        ("VOLTRUS_TEST_MACHINE", machine.into()),
        ("VOLTRUS_TEST_PAIR_GRACE_SECS", grace_secs.to_string()),
    ];
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_licence_covers_the_pair() {
    use voltrus_enterprise::licensing::{activation::test_support, fingerprint};

    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut a = Node::new(root.path(), "node-a", "primary", String::new());
    let mut b = Node::new(
        root.path(),
        "node-b",
        "standby",
        format!("127.0.0.1:{}", a.ha),
    );
    a.peer = format!("127.0.0.1:{}", b.ha);
    on_machine(&mut a, "machine-a", 3600);
    on_machine(&mut b, "machine-b", 3600);

    // ── one activation, on machine A only ──
    let activation_file = root.path().join("license-activation.bin");
    std::fs::write(
        &activation_file,
        test_support::sign(
            &fingerprint::test_fingerprint("machine-a").hash(),
            "enterprise",
            None,
        ),
    )
    .unwrap();
    seed_admin(&a.db()).await;
    let (ok, out) = a.cli(&[
        "--import-activation",
        activation_file.to_str().unwrap(),
        "config.yaml",
    ]);
    assert!(ok, "activation on machine A: {out}");

    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    assert!(licensed(&license_of(&a).await.unwrap()), "A is licensed");
    assert_eq!(api.status(&a).await.unwrap()["license"]["source"], "own");

    // ── B has no activation; it joins as the standby and runs with A's licence ──
    b.start();
    wait_up(&b).await;
    wait_streaming(&api, &b).await;
    let lb = wait_until(
        "B to run with the licence A shares",
        Duration::from_secs(20),
        || async { license_of(&b).await.filter(licensed) },
    )
    .await;
    // The public status shows only a hint of the key (core bf4b8fe): VOLTRUS-HA-TEST.
    assert_eq!(lb["license_key"], "****TEST");
    let sb = api.status(&b).await.unwrap();
    assert_eq!(sb["license"]["source"], "peer", "{sb}");
    assert_eq!(sb["license"]["holder_node_id"], "node-a");
    assert_eq!(
        scalar(&b.db(), "SELECT COUNT(*) FROM license_activation"),
        Some(0),
        "B never activated: the activation is machine-bound and does not replicate"
    );

    // ── kill -9 A: B takes over and keeps every Enterprise feature ──
    a.kill();
    let t = Instant::now();
    wait_role(&api, &b, "primary", Duration::from_secs(15)).await;
    measured(format!(
        "pair licence: unlicensed standby active {} ms after kill -9 of the licensed primary",
        t.elapsed().as_millis()
    ));
    assert!(
        licensed(&license_of(&b).await.unwrap()),
        "still licensed after failover"
    );
    let (s, _, _) = api
        .post(&b, "/api/v1/modbus-devices", device_json("after-failover"))
        .await
        .unwrap();
    assert!(
        (200..300).contains(&s),
        "the promoted standby accepts writes: {s}"
    );
    let (s, v) = api.get(&b, "/api/v1/compliance/config").await.unwrap();
    assert_eq!(
        s, 200,
        "Enterprise (Part 11) works on the promoted standby: {v}"
    );

    // ── and across a restart while A is still gone (the licence is persisted) ──
    b.kill();
    b.start();
    wait_up(&b).await;
    wait_role(&api, &b, "primary", Duration::from_secs(30)).await;
    assert!(
        licensed(&license_of(&b).await.unwrap()),
        "a restart inside the grace period keeps the borrowed licence"
    );

    // ── A comes back as B's standby; the licence is confirmed again ──
    let confirmed_before = api.status(&b).await.unwrap()["license"]["confirmed_at"].clone();
    sleep(Duration::from_millis(1100)).await;
    a.start();
    wait_up(&a).await;
    wait_streaming(&api, &a).await;
    wait_until(
        "A to confirm the licence to B again",
        Duration::from_secs(20),
        || async {
            let s = api.status(&b).await?;
            (s["license"]["source"] == "peer" && s["license"]["confirmed_at"] != confirmed_before)
                .then_some(())
        },
    )
    .await;
    assert!(licensed(&license_of(&a).await.unwrap()));
    assert_eq!(api.status(&a).await.unwrap()["license"]["source"], "own");

    // ── the grace period ends when the licensed partner stays away ──
    // B restarts with a 4 s grace period and pairs with A again (as primary or as
    // A's standby, whichever the restart timing gives), borrowing the licence again.
    // Then A dies for good.
    b.kill();
    on_machine(&mut b, "machine-b", 4);
    b.start();
    wait_up(&b).await;
    wait_until(
        "the pair to be back together with B borrowing the licence",
        Duration::from_secs(30),
        || async {
            let s = api.status(&b).await?;
            (s["peer_status"] == "connected"
                && s["license"]["source"] == "peer"
                && licensed(&license_of(&b).await?))
            .then_some(())
        },
    )
    .await;
    a.kill();
    wait_role(&api, &b, "primary", Duration::from_secs(15)).await;
    let gone = wait_until(
        "B's borrowed licence to lapse after its grace period",
        Duration::from_secs(30),
        || async { license_of(&b).await.filter(|l| !licensed(l)) },
    )
    .await;
    assert_eq!(gone["status"], "Unactivated", "{gone}");
    let sb = api.status(&b).await.unwrap();
    assert_eq!(sb["license"]["source"], "expired", "{sb}");
    assert_eq!(
        sb["role"], "primary",
        "the core keeps running without the licence"
    );
    assert!(b.log().contains("no longer in force"));
    let (s, _) = api.get(&b, "/api/v1/compliance/config").await.unwrap();
    assert_eq!(s, 403, "Enterprise features are off after the grace period");

    // ── a third machine with a copy of A's licence is refused ──
    let mut c = Node::new(root.path(), "node-c", "primary", "127.0.0.1:1".into());
    c.ha_enabled = false;
    on_machine(&mut c, "machine-c", 3600);
    seed_admin(&c.db()).await;
    let (ok, out) = c.cli(&[
        "--import-activation",
        activation_file.to_str().unwrap(),
        "config.yaml",
    ]);
    assert!(
        !ok,
        "the activation file does not import on another machine"
    );
    assert!(out.contains("different machine"), "{out}");
    // Copy A's whole database (with its stored activation) instead. A was killed
    // with -9, so part of its data is still in its -wal file: take a consistent
    // copy through SQLite. C's own database goes first, with its -wal and -shm:
    // SQLite would replay C's leftover WAL frames onto A's pages ("database disk
    // image is malformed").
    a.kill();
    for suffix in ["", "-wal", "-shm"] {
        let f = PathBuf::from(format!("{}{suffix}", c.db().display()));
        if f.exists() {
            std::fs::remove_file(f).unwrap();
        }
    }
    Connection::open(a.db())
        .unwrap()
        .execute("VACUUM INTO ?1", [c.db().to_str().unwrap()])
        .unwrap();
    c.start();
    wait_up(&c).await;
    let lc = license_of(&c).await.unwrap();
    assert_eq!(lc["status"], "InvalidFingerprint", "{lc}");
    assert_eq!(lc["feature_flags"]["ha"], false);
    let capi = Api::login(&c).await;
    let (s, _) = capi.get(&c, "/api/v1/compliance/config").await.unwrap();
    assert_eq!(s, 403, "no Enterprise feature on the copy");
    c.kill();

    // An unpaired machine configured as a standby has no licence and never takes over.
    let mut d = Node::new(
        root.path(),
        "node-d",
        "standby",
        format!("127.0.0.1:{}", free_port()),
    );
    on_machine(&mut d, "machine-d", 3600);
    seed_admin(&d.db()).await;
    d.start();
    assert_eq!(wait_up(&d).await.as_deref(), Some("standby"));
    let dapi = Api::login(&d).await;
    let sd = wait_until(
        "the unpaired standby to report why it does not take over",
        Duration::from_secs(20),
        || async {
            dapi.status(&d).await.filter(|s| {
                s["promotion_blocked"]
                    .as_str()
                    .is_some_and(|m| m.contains("licence"))
            })
        },
    )
    .await;
    assert_eq!(sd["role"], "standby");
    assert_eq!(sd["license"]["source"], "none");
    assert!(!licensed(&license_of(&d).await.unwrap()));
    d.kill();
    b.kill();
}

// ───────────────────────── the cost of capturing changes ─────────────────────────

/// `cargo test --features ha-test-node --test ha_pair -- --ignored --nocapture changelog_overhead`
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "benchmark"]
async fn changelog_overhead_on_telemetry_inserts() {
    let _serial = SERIAL.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bench.db");
    let storage = voltrus::storage::Storage::new(db.to_str().unwrap()).unwrap();

    async fn run(
        storage: &voltrus::storage::Storage,
        batches: usize,
        metrics: usize,
        base_ts: i64,
    ) -> f64 {
        let t = Instant::now();
        for i in 0..batches {
            let rows: Vec<(String, i64, String, f64)> = (0..metrics)
                .map(|m| {
                    (
                        "dev".to_string(),
                        base_ts + i as i64,
                        format!("m{m}"),
                        i as f64,
                    )
                })
                .collect();
            storage.insert_batch(&rows).await.unwrap();
        }
        (batches * metrics) as f64 / t.elapsed().as_secs_f64()
    }

    for (batches, metrics, label) in [
        (20_000usize, 6usize, "1 device, 6 metrics per batch"),
        (2_000, 600, "100 devices, 600 rows per batch"),
    ] {
        let off = run(&storage, batches, metrics, 0).await;
        storage
            .with_conn(|c| {
                voltrus_enterprise::ha::store::init_schema(c)?;
                voltrus_enterprise::ha::store::install_triggers(c)?;
                Ok(())
            })
            .await
            .unwrap();
        let on = run(&storage, batches, metrics, 10_000_000).await;
        let on_pruned = {
            // The shipper acknowledges and prunes as it goes.
            let t = Instant::now();
            for i in 0..batches {
                let rows: Vec<(String, i64, String, f64)> = (0..metrics)
                    .map(|m| {
                        (
                            "dev".to_string(),
                            20_000_000 + i as i64,
                            format!("m{m}"),
                            i as f64,
                        )
                    })
                    .collect();
                storage.insert_batch(&rows).await.unwrap();
                if i % 200 == 0 {
                    storage
                        .with_conn(|c| {
                            let max = voltrus_enterprise::ha::store::max_seq(c)?;
                            voltrus_enterprise::ha::store::prune_log(c, max)?;
                            Ok(())
                        })
                        .await
                        .unwrap();
                }
            }
            (batches * metrics) as f64 / t.elapsed().as_secs_f64()
        };
        measured(format!(
            "telemetry inserts, {label}: {off:.0} rows/s without triggers, {on:.0} rows/s with the change log ({:.0}% of baseline), {on_pruned:.0} rows/s with the log pruned as it is acknowledged",
            on / off * 100.0
        ));
        storage
            .with_conn(|c| {
                voltrus_enterprise::ha::store::teardown(c)?;
                Ok(())
            })
            .await
            .unwrap();
    }
}

/// Health-based switchover (`ha/health.rs`): both nodes of a test pair reach the
/// same devices, so each node's error score comes from a file
/// (`VOLTRUS_HA_TEST_HEALTH_FILE`, test nodes only). The standby must take over
/// only when the primary is worse by the margin for the whole hold time, never
/// when both are degraded alike or the primary's link flaps, and not hand back
/// within the hold-down.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn health_switchover_holds_ignores_flapping_and_both_degraded_and_never_hands_back_early() {
    let _serial = SERIAL.lock().await;
    let root = tempfile::tempdir().unwrap();
    let mut a = Node::new(root.path(), "node-a", "primary", String::new());
    let mut b = Node::new(
        root.path(),
        "node-b",
        "standby",
        format!("127.0.0.1:{}", a.ha),
    );
    a.peer = format!("127.0.0.1:{}", b.ha);
    let health = "  health:\n    margin: 30\n    hold_secs: 3\n    hold_down_secs: 20\n    probe_interval_ms: 250\n";
    let score = |n: &Node, e: u32| std::fs::write(n.dir.join("health"), e.to_string()).unwrap();
    for n in [&mut a, &mut b] {
        n.ha_extra = health.into();
        let file = n.dir.join("health").display().to_string();
        n.env.push(("VOLTRUS_HA_TEST_HEALTH_FILE", file));
    }
    score(&a, 0);
    score(&b, 0);

    seed_admin(&a.db()).await;
    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    b.start();
    wait_up(&b).await;
    wait_streaming(&api, &b).await;
    // Both see each other's score.
    wait_until("scores exchanged", Duration::from_secs(10), || async {
        api.status(&b)
            .await
            .filter(|s| s["health"]["peer"]["error"] == 0 && s["health"]["own"]["error"] == 0)
    })
    .await;
    sleep(Duration::from_secs(4)).await; // past the first hold

    let still_primary = |what: &'static str| {
        let api = &api;
        let a = &a;
        async move {
            let s = api.status(a).await.expect("status of node-a");
            assert!(
                is_active(&s) && role_of(&s) == "primary",
                "{what}: node-a must stay primary: {s}"
            );
        }
    };

    // ── both degraded alike: the PLC is off for both ──
    score(&a, 100);
    score(&b, 100);
    sleep(Duration::from_secs(8)).await;
    still_primary("both degraded").await;
    measured("both nodes at error 100 for 8 s: no switchover".into());

    // ── the primary's device link flaps: down 1.5 s, up 1 s, for 15 s ──
    score(&b, 0);
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(15) {
        score(&a, 100);
        sleep(Duration::from_millis(1500)).await;
        score(&a, 0);
        sleep(Duration::from_millis(1000)).await;
    }
    still_primary("flapping link").await;
    measured("primary flapping 100/0 (1.5 s / 1 s) for 15 s with a 3 s hold: no switchover".into());

    // ── the primary loses its devices for good ──
    let lost = Instant::now();
    score(&a, 100);
    let sb = wait_role(&api, &b, "primary", Duration::from_secs(20)).await;
    let took = lost.elapsed();
    assert!(
        sb["failover_reason"]
            .as_str()
            .unwrap_or("")
            .starts_with("health:"),
        "reason: {}",
        sb["failover_reason"]
    );
    assert!(
        took >= Duration::from_secs(3),
        "not before the hold: {took:?}"
    );
    wait_role(&api, &a, "standby", Duration::from_secs(20)).await;
    measured(format!(
        "primary at error 100, standby at 0: switchover complete {} ms after the change (hold 3 s)",
        took.as_millis()
    ));

    // ── hold-down: the new primary does worse at once; no hand back for 20 s ──
    let switched = Instant::now();
    score(&a, 0);
    score(&b, 100);
    sleep(Duration::from_secs(12)).await;
    let sa = api.status(&a).await.unwrap();
    assert_eq!(
        role_of(&sa),
        "standby",
        "no hand back inside the hold-down: {sa}"
    );
    assert!(sa["health"]["quiet_for_ms"].as_u64().unwrap() > 0);
    // Once the hold-down is over it hands back.
    wait_role(&api, &a, "primary", Duration::from_secs(25)).await;
    measured(format!(
        "hand back only after the 20 s hold-down: {} ms after the first switchover",
        switched.elapsed().as_millis()
    ));

    // ── the takeover alarm ──
    // Both health switchovers raised one on the node that took over, with the
    // failover reason, as a warning event alarm; each replicated to the partner.
    let takeovers = |n: &Node| {
        scalar(
            &n.db(),
            "SELECT COUNT(*) FROM alarms WHERE source_key = 'ha:takeover'",
        )
    };
    wait_until(
        "two takeover alarms on A",
        Duration::from_secs(10),
        || async { (takeovers(&a) == Some(2)).then_some(()) },
    )
    .await;
    wait_until("and replicated to B", Duration::from_secs(10), || async {
        (takeovers(&b) == Some(2)).then_some(())
    })
    .await;
    let (_, alarms) = api
        .get(&a, "/api/v1/alarms?status=all&limit=100")
        .await
        .unwrap();
    let mine: Vec<&Value> = alarms
        .as_array()
        .unwrap()
        .iter()
        .filter(|al| al["source_key"] == "ha:takeover")
        .collect();
    assert_eq!(mine.len(), 2, "both in the alarm list: {alarms}");
    for al in &mine {
        assert_eq!(al["severity"], "warning");
        let msg = al["message"].as_str().unwrap();
        assert!(
            msg.contains("took over as primary (health: the primary's error score 100"),
            "{msg}"
        );
    }
    let sa = api.status(&a).await.unwrap();
    let newest = mine
        .iter()
        .max_by_key(|al| al["id"].as_i64().unwrap())
        .unwrap();
    assert!(
        newest["message"]
            .as_str()
            .unwrap()
            .contains(sa["failover_reason"].as_str().unwrap()),
        "the same text as failover_reason"
    );

    // A switchover an operator asks for raises none.
    let (s, v, _) = api
        .post(&a, "/api/v1/ha/force-failover?wait_secs=30", json!({}))
        .await
        .unwrap();
    assert_eq!(s, 200, "operator switchover: {v}");
    wait_role(&api, &b, "primary", Duration::from_secs(20)).await;
    sleep(Duration::from_secs(2)).await;
    assert_eq!(
        takeovers(&b),
        Some(2),
        "no alarm for an operator switchover"
    );

    // A crash failover raises one, with its reason.
    b.kill();
    let pa = wait_role(&api, &a, "primary", Duration::from_secs(20)).await;
    wait_until(
        "the crash takeover alarm",
        Duration::from_secs(10),
        || async { (takeovers(&a) == Some(3)).then_some(()) },
    )
    .await;
    let crash_msg: String = ro(&a.db())
        .unwrap()
        .query_row(
            "SELECT message FROM alarms WHERE source_key = 'ha:takeover' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        crash_msg.contains("no answer from the primary"),
        "{crash_msg}"
    );
    assert!(crash_msg.contains(pa["failover_reason"].as_str().unwrap()));
    measured(format!("crash failover alarm: {crash_msg}"));

    // It survives a restart of the node, and an operator acknowledges it.
    a.kill();
    a.start();
    wait_up(&a).await;
    let api = Api::login(&a).await;
    assert_eq!(takeovers(&a), Some(3), "alarms survive the restart");
    let id: i64 = ro(&a.db())
        .unwrap()
        .query_row(
            "SELECT id FROM alarms WHERE source_key = 'ha:takeover' ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    wait_role(&api, &a, "primary", Duration::from_secs(30)).await;
    let (s, v, _) = api
        .post(&a, &format!("/api/v1/alarms/{id}/acknowledge"), json!({}))
        .await
        .unwrap();
    assert!((200..300).contains(&s), "acknowledge: {s} {v}");
    let acked = scalar(
        &a.db(),
        &format!(
            "SELECT COUNT(*) FROM alarms WHERE id = {id} AND acknowledged_at IS NOT NULL AND resolved_at IS NOT NULL"
        ),
    );
    assert_eq!(
        acked,
        Some(1),
        "acknowledged, and the event alarm resolved with it"
    );
}
