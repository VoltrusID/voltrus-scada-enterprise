//! Tables of energy per work order (`energy_wo_*`). Created with the other
//! energy tables at start, so hot standby replicates them.

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::alloc::Rule;
use super::ingest::{EventKind, Folded, OrderEvent, Source, fold};
use super::tou::TouTariff;

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS energy_wo_tariff (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        currency TEXT NOT NULL,
        timezone TEXT NOT NULL,
        bands TEXT NOT NULL,
        note TEXT NOT NULL DEFAULT '',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS energy_wo_line (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        codes TEXT NOT NULL DEFAULT '',
        tariff_id INTEGER,
        rule TEXT NOT NULL DEFAULT 'runtime' CHECK (rule IN ('runtime', 'quantity', 'fixed')),
        changeover_max_secs INTEGER NOT NULL DEFAULT 3600,
        demand_secs INTEGER NOT NULL DEFAULT 900,
        co2_kg_per_kwh REAL,
        unit TEXT NOT NULL DEFAULT 'unit',
        plc TEXT,
        plc_state TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS energy_wo_meter (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL,
        device_id TEXT NOT NULL,
        kwh_metric TEXT NOT NULL,
        multiplier REAL NOT NULL DEFAULT 1,
        rollover REAL,
        max_gap_secs INTEGER NOT NULL DEFAULT 300,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS energy_wo_line_meter (
        line_id INTEGER NOT NULL,
        meter_id INTEGER NOT NULL,
        weight REAL NOT NULL DEFAULT 1,
        PRIMARY KEY (line_id, meter_id)
    );
    CREATE TABLE IF NOT EXISTS energy_wo_order (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        line_id INTEGER NOT NULL,
        ext_id TEXT NOT NULL,
        product TEXT NOT NULL DEFAULT '',
        source TEXT NOT NULL,
        start_ts INTEGER,
        end_ts INTEGER,
        open_since INTEGER,
        segments TEXT NOT NULL DEFAULT '[]',
        qty_good REAL NOT NULL DEFAULT 0,
        qty_reject REAL NOT NULL DEFAULT 0,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        UNIQUE (line_id, ext_id)
    );
    CREATE INDEX IF NOT EXISTS idx_energy_wo_order_time ON energy_wo_order(start_ts);
    CREATE TABLE IF NOT EXISTS energy_wo_event (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        order_id INTEGER NOT NULL,
        key TEXT NOT NULL,
        kind TEXT NOT NULL,
        ts INTEGER NOT NULL,
        station TEXT NOT NULL DEFAULT '',
        op_seq INTEGER,
        qty_good REAL NOT NULL DEFAULT 0,
        qty_reject REAL NOT NULL DEFAULT 0,
        source TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        UNIQUE (order_id, key)
    );
    CREATE TABLE IF NOT EXISTS energy_wo_product (
        product TEXT PRIMARY KEY,
        baseline_kwh_per_unit REAL
    );
    CREATE TABLE IF NOT EXISTS energy_wo_config (
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );";

pub(crate) fn ensure_schema(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(SCHEMA)
}

// ── Tariffs ──

fn tariff_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TouTariff> {
    let bands: String = r.get(4)?;
    Ok(TouTariff {
        id: r.get(0)?,
        name: r.get(1)?,
        currency: r.get(2)?,
        timezone: r.get(3)?,
        bands: serde_json::from_str(&bands).unwrap_or_default(),
        note: r.get(5)?,
    })
}

pub fn list_tariffs(c: &Connection) -> Result<Vec<TouTariff>> {
    let mut st = c.prepare(
        "SELECT id, name, currency, timezone, bands, note FROM energy_wo_tariff ORDER BY id",
    )?;
    Ok(st
        .query_map([], tariff_row)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn get_tariff(c: &Connection, id: i64) -> Result<Option<TouTariff>> {
    Ok(c.query_row(
        "SELECT id, name, currency, timezone, bands, note FROM energy_wo_tariff WHERE id = ?1",
        [id],
        tariff_row,
    )
    .optional()?)
}

pub fn save_tariff(c: &Connection, t: &TouTariff, now: i64) -> Result<i64> {
    let bands = serde_json::to_string(&t.bands)?;
    if t.id > 0 {
        let n = c.execute(
            "UPDATE energy_wo_tariff SET name=?2, currency=?3, timezone=?4, bands=?5, note=?6, updated_at=?7 WHERE id=?1",
            params![t.id, t.name, t.currency, t.timezone, bands, t.note, now],
        )?;
        anyhow::ensure!(n == 1, "tariff not found");
        return Ok(t.id);
    }
    c.execute(
        "INSERT INTO energy_wo_tariff (name, currency, timezone, bands, note, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![t.name, t.currency, t.timezone, bands, t.note, now],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn delete_tariff(c: &Connection, id: i64) -> Result<bool> {
    c.execute(
        "UPDATE energy_wo_line SET tariff_id = NULL WHERE tariff_id = ?1",
        [id],
    )?;
    Ok(c.execute("DELETE FROM energy_wo_tariff WHERE id = ?1", [id])? > 0)
}

// ── Meters ──

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WoMeter {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// Historian device and cumulative kWh tag.
    pub device_id: String,
    pub kwh_metric: String,
    /// CT × PT × unit (0.001 for a Wh counter).
    #[serde(default = "one")]
    pub multiplier: f64,
    #[serde(default)]
    pub rollover: Option<f64>,
    /// Longest step between samples that still counts as continuous.
    #[serde(default = "default_gap")]
    pub max_gap_secs: i64,
}

fn one() -> f64 {
    1.0
}
fn default_gap() -> i64 {
    300
}

impl WoMeter {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > 120 {
            return Err("meter name is required".into());
        }
        if self.device_id.trim().is_empty() || self.kwh_metric.trim().is_empty() {
            return Err("device and kWh tag are required".into());
        }
        if !(self.multiplier.is_finite() && self.multiplier > 0.0) {
            return Err("multiplier must be positive".into());
        }
        if self.rollover.is_some_and(|r| !(r.is_finite() && r > 0.0)) {
            return Err("rollover must be positive".into());
        }
        if !(10..=86_400).contains(&self.max_gap_secs) {
            return Err("max_gap_secs must be 10 to 86400".into());
        }
        Ok(())
    }
}

fn meter_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WoMeter> {
    Ok(WoMeter {
        id: r.get(0)?,
        name: r.get(1)?,
        device_id: r.get(2)?,
        kwh_metric: r.get(3)?,
        multiplier: r.get(4)?,
        rollover: r.get(5)?,
        max_gap_secs: r.get(6)?,
    })
}

const METER_COLS: &str = "id, name, device_id, kwh_metric, multiplier, rollover, max_gap_secs";

pub fn list_meters(c: &Connection) -> Result<Vec<WoMeter>> {
    let mut st = c.prepare(&format!(
        "SELECT {METER_COLS} FROM energy_wo_meter ORDER BY id"
    ))?;
    Ok(st
        .query_map([], meter_row)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn save_meter(c: &Connection, m: &WoMeter, now: i64) -> Result<i64> {
    if m.id > 0 {
        let n = c.execute(
            "UPDATE energy_wo_meter SET name=?2, device_id=?3, kwh_metric=?4, multiplier=?5, rollover=?6, max_gap_secs=?7, updated_at=?8 WHERE id=?1",
            params![m.id, m.name, m.device_id, m.kwh_metric, m.multiplier, m.rollover, m.max_gap_secs, now],
        )?;
        anyhow::ensure!(n == 1, "meter not found");
        return Ok(m.id);
    }
    c.execute(
        "INSERT INTO energy_wo_meter (name, device_id, kwh_metric, multiplier, rollover, max_gap_secs, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![m.name, m.device_id, m.kwh_metric, m.multiplier, m.rollover, m.max_gap_secs, now],
    )?;
    Ok(c.last_insert_rowid())
}

pub fn delete_meter(c: &Connection, id: i64) -> Result<bool> {
    c.execute("DELETE FROM energy_wo_line_meter WHERE meter_id = ?1", [id])?;
    Ok(c.execute("DELETE FROM energy_wo_meter WHERE id = ?1", [id])? > 0)
}

// ── Lines ──

/// PLC tags that tell which order runs on a line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlcBinding {
    pub device_id: String,
    /// Numeric order number; 0 means no order.
    pub order_metric: String,
    /// Running bit: above 0.5 is running.
    pub running_metric: String,
    /// Cumulative good / reject counters (optional).
    #[serde(default)]
    pub good_metric: Option<String>,
    #[serde(default)]
    pub reject_metric: Option<String>,
    /// Order number prefix (`PLC-` turns 4711 into `PLC-4711`).
    #[serde(default)]
    pub order_prefix: String,
    /// Product of an order: a recipe/product number tag and its names.
    #[serde(default)]
    pub product_metric: Option<String>,
    #[serde(default)]
    pub products: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LineMeterRef {
    pub meter_id: i64,
    #[serde(default = "one")]
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WoLine {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// Codes this line is known by in other systems (MES line or station
    /// codes), matched case-insensitively.
    #[serde(default)]
    pub codes: Vec<String>,
    #[serde(default)]
    pub tariff_id: Option<i64>,
    #[serde(default)]
    pub rule: Rule,
    #[serde(default = "default_changeover")]
    pub changeover_max_secs: i64,
    #[serde(default = "default_demand")]
    pub demand_secs: i64,
    /// Grid emission factor, kg CO2 per kWh. `None`: no CO2 on reports.
    #[serde(default)]
    pub co2_kg_per_kwh: Option<f64>,
    /// Name of a unit of output (`bottle`, `case`, `kg`).
    #[serde(default = "default_unit")]
    pub unit: String,
    #[serde(default)]
    pub plc: Option<PlcBinding>,
    #[serde(default)]
    pub meters: Vec<LineMeterRef>,
}

fn default_changeover() -> i64 {
    3600
}
fn default_demand() -> i64 {
    900
}
fn default_unit() -> String {
    "unit".into()
}

impl WoLine {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > 120 {
            return Err("line name is required".into());
        }
        if self.codes.len() > 20 || self.codes.iter().any(|c| c.len() > 64) {
            return Err("at most 20 codes of 64 characters".into());
        }
        if !(0..=7 * 86_400).contains(&self.changeover_max_secs) {
            return Err("changeover_max_secs must be 0 to 604800".into());
        }
        if !(60..=3600).contains(&self.demand_secs) {
            return Err("demand_secs must be 60 to 3600".into());
        }
        if self
            .co2_kg_per_kwh
            .is_some_and(|f| !(f.is_finite() && (0.0..10.0).contains(&f)))
        {
            return Err("co2_kg_per_kwh must be 0 to 10".into());
        }
        if self.unit.trim().is_empty() || self.unit.len() > 24 {
            return Err("unit is required (at most 24 characters)".into());
        }
        if self
            .meters
            .iter()
            .any(|m| !(m.weight.is_finite() && m.weight >= 0.0))
        {
            return Err("meter weights must be zero or positive".into());
        }
        if let Some(p) = &self.plc
            && (p.device_id.trim().is_empty()
                || p.order_metric.trim().is_empty()
                || p.running_metric.trim().is_empty())
        {
            return Err("a PLC binding needs a device, an order tag and a running tag".into());
        }
        Ok(())
    }
}

fn line_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WoLine> {
    let codes: String = r.get(2)?;
    let rule: String = r.get(4)?;
    let plc: Option<String> = r.get(9)?;
    Ok(WoLine {
        id: r.get(0)?,
        name: r.get(1)?,
        codes: codes
            .split(',')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect(),
        tariff_id: r.get(3)?,
        rule: Rule::parse(&rule).unwrap_or_default(),
        changeover_max_secs: r.get(5)?,
        demand_secs: r.get(6)?,
        co2_kg_per_kwh: r.get(7)?,
        unit: r.get(8)?,
        plc: plc.and_then(|s| serde_json::from_str(&s).ok()),
        meters: Vec::new(),
    })
}

const LINE_COLS: &str =
    "id, name, codes, tariff_id, rule, changeover_max_secs, demand_secs, co2_kg_per_kwh, unit, plc";

fn line_meters(c: &Connection, line_id: i64) -> Result<Vec<LineMeterRef>> {
    let mut st = c.prepare(
        "SELECT meter_id, weight FROM energy_wo_line_meter WHERE line_id = ?1 ORDER BY meter_id",
    )?;
    Ok(st
        .query_map([line_id], |r| {
            Ok(LineMeterRef {
                meter_id: r.get(0)?,
                weight: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn list_lines(c: &Connection) -> Result<Vec<WoLine>> {
    let mut st = c.prepare(&format!(
        "SELECT {LINE_COLS} FROM energy_wo_line ORDER BY name, id"
    ))?;
    let mut lines: Vec<WoLine> = st
        .query_map([], line_row)?
        .collect::<rusqlite::Result<_>>()?;
    for l in &mut lines {
        l.meters = line_meters(c, l.id)?;
    }
    Ok(lines)
}

pub fn get_line(c: &Connection, id: i64) -> Result<Option<WoLine>> {
    let l = c
        .query_row(
            &format!("SELECT {LINE_COLS} FROM energy_wo_line WHERE id = ?1"),
            [id],
            line_row,
        )
        .optional()?;
    Ok(match l {
        Some(mut l) => {
            l.meters = line_meters(c, l.id)?;
            Some(l)
        }
        None => None,
    })
}

/// The line known by `code` (a line code, a station code or the line's name).
pub fn line_by_code(c: &Connection, code: &str) -> Result<Option<WoLine>> {
    let code = code.trim().to_lowercase();
    if code.is_empty() {
        return Ok(None);
    }
    Ok(list_lines(c)?.into_iter().find(|l| {
        l.name.to_lowercase() == code
            || l.codes.iter().any(|x| x.trim().to_lowercase() == code)
            || l.id.to_string() == code
    }))
}

pub fn save_line(c: &Connection, l: &WoLine, now: i64) -> Result<i64> {
    let codes = l
        .codes
        .iter()
        .map(|s| s.trim().replace(',', " "))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(",");
    let plc = l.plc.as_ref().map(serde_json::to_string).transpose()?;
    let id = if l.id > 0 {
        let n = c.execute(
            "UPDATE energy_wo_line SET name=?2, codes=?3, tariff_id=?4, rule=?5, changeover_max_secs=?6,
             demand_secs=?7, co2_kg_per_kwh=?8, unit=?9, plc=?10, updated_at=?11 WHERE id=?1",
            params![l.id, l.name, codes, l.tariff_id, l.rule.as_str(), l.changeover_max_secs,
                l.demand_secs, l.co2_kg_per_kwh, l.unit, plc, now],
        )?;
        anyhow::ensure!(n == 1, "line not found");
        l.id
    } else {
        c.execute(
            "INSERT INTO energy_wo_line (name, codes, tariff_id, rule, changeover_max_secs, demand_secs,
             co2_kg_per_kwh, unit, plc, created_at, updated_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10)",
            params![l.name, codes, l.tariff_id, l.rule.as_str(), l.changeover_max_secs, l.demand_secs,
                l.co2_kg_per_kwh, l.unit, plc, now],
        )?;
        c.last_insert_rowid()
    };
    c.execute("DELETE FROM energy_wo_line_meter WHERE line_id = ?1", [id])?;
    for m in &l.meters {
        c.execute(
            "INSERT OR REPLACE INTO energy_wo_line_meter (line_id, meter_id, weight) VALUES (?1, ?2, ?3)",
            params![id, m.meter_id, m.weight],
        )?;
    }
    Ok(id)
}

pub fn delete_line(c: &Connection, id: i64) -> Result<bool> {
    c.execute(
        "DELETE FROM energy_wo_event WHERE order_id IN (SELECT id FROM energy_wo_order WHERE line_id = ?1)",
        [id],
    )?;
    c.execute("DELETE FROM energy_wo_order WHERE line_id = ?1", [id])?;
    c.execute("DELETE FROM energy_wo_line_meter WHERE line_id = ?1", [id])?;
    Ok(c.execute("DELETE FROM energy_wo_line WHERE id = ?1", [id])? > 0)
}

pub fn plc_state(c: &Connection, line_id: i64) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT plc_state FROM energy_wo_line WHERE id = ?1",
        [line_id],
        |r| r.get(0),
    )
    .optional()?
    .flatten())
}

pub fn set_plc_state(c: &Connection, line_id: i64, state: &str) -> Result<()> {
    c.execute(
        "UPDATE energy_wo_line SET plc_state = ?2 WHERE id = ?1",
        params![line_id, state],
    )?;
    Ok(())
}

// ── Orders and events ──

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WoOrder {
    pub id: i64,
    pub line_id: i64,
    /// The order number in the source system.
    pub ext_id: String,
    pub product: String,
    pub source: String,
    pub start: Option<i64>,
    pub end: Option<i64>,
    pub running: bool,
    pub open_since: Option<i64>,
    pub segments: Vec<(i64, i64)>,
    pub qty_good: f64,
    pub qty_reject: f64,
    pub updated_at: i64,
}

impl WoOrder {
    pub fn folded(&self) -> Folded {
        Folded {
            segments: self.segments.clone(),
            open_since: self.open_since,
            start: self.start,
            end: self.end,
            qty_good: self.qty_good,
            qty_reject: self.qty_reject,
        }
    }
}

fn order_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<WoOrder> {
    let segs: String = r.get(8)?;
    let open: Option<i64> = r.get(7)?;
    Ok(WoOrder {
        id: r.get(0)?,
        line_id: r.get(1)?,
        ext_id: r.get(2)?,
        product: r.get(3)?,
        source: r.get(4)?,
        start: r.get(5)?,
        end: r.get(6)?,
        running: open.is_some(),
        open_since: open,
        segments: serde_json::from_str(&segs).unwrap_or_default(),
        qty_good: r.get(9)?,
        qty_reject: r.get(10)?,
        updated_at: r.get(11)?,
    })
}

const ORDER_COLS: &str = "id, line_id, ext_id, product, source, start_ts, end_ts, open_since, segments, qty_good, qty_reject, updated_at";

/// Orders that ran in `[from, to)` (or are still running and started before `to`).
pub fn orders_in(c: &Connection, from: i64, to: i64, line_id: Option<i64>) -> Result<Vec<WoOrder>> {
    let mut st = c.prepare(&format!(
        "SELECT {ORDER_COLS} FROM energy_wo_order
         WHERE start_ts IS NOT NULL AND start_ts < ?2
           AND (open_since IS NOT NULL OR COALESCE(end_ts, start_ts) > ?1)
           AND (?3 IS NULL OR line_id = ?3)
         ORDER BY start_ts, id"
    ))?;
    Ok(st
        .query_map(params![from, to, line_id], order_row)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn get_order(c: &Connection, id: i64) -> Result<Option<WoOrder>> {
    Ok(c.query_row(
        &format!("SELECT {ORDER_COLS} FROM energy_wo_order WHERE id = ?1"),
        [id],
        order_row,
    )
    .optional()?)
}

pub fn open_order_on(c: &Connection, line_id: i64) -> Result<Option<WoOrder>> {
    Ok(c.query_row(
        &format!(
            "SELECT {ORDER_COLS} FROM energy_wo_order WHERE line_id = ?1 AND open_since IS NOT NULL
             ORDER BY open_since DESC LIMIT 1"
        ),
        [line_id],
        order_row,
    )
    .optional()?)
}

pub fn delete_order(c: &Connection, id: i64) -> Result<bool> {
    c.execute("DELETE FROM energy_wo_event WHERE order_id = ?1", [id])?;
    Ok(c.execute("DELETE FROM energy_wo_order WHERE id = ?1", [id])? > 0)
}

pub fn order_events(c: &Connection, order_id: i64) -> Result<Vec<(String, String, OrderEvent)>> {
    let mut st = c.prepare(
        "SELECT key, source, kind, ts, station, op_seq, qty_good, qty_reject FROM energy_wo_event
         WHERE order_id = ?1 ORDER BY ts, id",
    )?;
    let rows = st.query_map([order_id], |r| {
        let kind: String = r.get(2)?;
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            OrderEvent {
                kind: EventKind::parse(&kind).unwrap_or(EventKind::Qty),
                ts: r.get(3)?,
                station: r.get(4)?,
                op_seq: r.get(5)?,
                qty_good: r.get(6)?,
                qty_reject: r.get(7)?,
            },
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// What an ingested event did.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Ingested {
    pub order_id: i64,
    /// False when the event key was already stored (a retry): nothing changed.
    pub stored: bool,
}

/// Store one event of order `ext_id` on `line_id` and fold the order again.
/// Keys starting with `rec:` replace an earlier event with the same key (full
/// records may be sent again with corrections); other keys are stored once.
#[allow(clippy::too_many_arguments)]
pub fn ingest(
    c: &Connection,
    line_id: i64,
    ext_id: &str,
    product: Option<&str>,
    source: Source,
    key: &str,
    ev: &OrderEvent,
    now: i64,
) -> Result<Ingested> {
    let tx = c.unchecked_transaction()?;
    let existing: Option<i64> = tx
        .query_row(
            "SELECT id FROM energy_wo_order WHERE line_id = ?1 AND ext_id = ?2",
            params![line_id, ext_id],
            |r| r.get(0),
        )
        .optional()?;
    let order_id = match existing {
        Some(id) => {
            if let Some(p) = product.filter(|p| !p.is_empty()) {
                tx.execute(
                    "UPDATE energy_wo_order SET product = ?2 WHERE id = ?1",
                    params![id, p],
                )?;
            }
            id
        }
        None => {
            tx.execute(
                "INSERT INTO energy_wo_order (line_id, ext_id, product, source, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5)",
                params![line_id, ext_id, product.unwrap_or(""), source.as_str(), now],
            )?;
            tx.last_insert_rowid()
        }
    };
    if key.starts_with("rec:") {
        tx.execute(
            "DELETE FROM energy_wo_event WHERE order_id = ?1 AND key = ?2",
            params![order_id, key],
        )?;
    }
    let n = tx.execute(
        "INSERT OR IGNORE INTO energy_wo_event (order_id, key, kind, ts, station, op_seq, qty_good, qty_reject, source, received_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![order_id, key, ev.kind.as_str(), ev.ts, ev.station, ev.op_seq, ev.qty_good,
            ev.qty_reject, source.as_str(), now],
    )?;
    if n > 0 {
        refold(&tx, order_id, now)?;
    }
    tx.commit()?;
    Ok(Ingested {
        order_id,
        stored: n > 0,
    })
}

/// Rebuild an order's segments and quantities from all its events.
pub fn refold(c: &Connection, order_id: i64, now: i64) -> Result<()> {
    let events: Vec<OrderEvent> = order_events(c, order_id)?
        .into_iter()
        .map(|e| e.2)
        .collect();
    let f = fold(&events);
    c.execute(
        "UPDATE energy_wo_order SET start_ts=?2, end_ts=?3, open_since=?4, segments=?5, qty_good=?6,
         qty_reject=?7, updated_at=?8 WHERE id=?1",
        params![order_id, f.start, f.end, f.open_since, serde_json::to_string(&f.segments)?,
            f.qty_good, f.qty_reject, now],
    )?;
    Ok(())
}

// ── Products and settings ──

pub fn baselines(c: &Connection) -> Result<std::collections::HashMap<String, f64>> {
    let mut st = c.prepare(
        "SELECT product, baseline_kwh_per_unit FROM energy_wo_product WHERE baseline_kwh_per_unit IS NOT NULL",
    )?;
    Ok(st
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn set_baseline(c: &Connection, product: &str, v: Option<f64>) -> Result<()> {
    match v {
        Some(v) => c.execute(
            "INSERT INTO energy_wo_product (product, baseline_kwh_per_unit) VALUES (?1, ?2)
             ON CONFLICT(product) DO UPDATE SET baseline_kwh_per_unit = excluded.baseline_kwh_per_unit",
            params![product, v],
        )?,
        None => c.execute("DELETE FROM energy_wo_product WHERE product = ?1", [product])?,
    };
    Ok(())
}

pub fn get_config(c: &Connection, key: &str) -> Result<Option<String>> {
    Ok(c.query_row(
        "SELECT value FROM energy_wo_config WHERE key = ?1",
        [key],
        |r| r.get(0),
    )
    .optional()?)
}

pub fn set_config(c: &Connection, key: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(v) => c.execute(
            "INSERT INTO energy_wo_config (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, v],
        )?,
        None => c.execute("DELETE FROM energy_wo_config WHERE key = ?1", [key])?,
    };
    Ok(())
}
