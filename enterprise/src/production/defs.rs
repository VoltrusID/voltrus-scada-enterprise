//! Production line definitions, read from the tags' `source_config.production`.

use serde::{Deserialize, Serialize};
use voltrus::models::DataSource;

use crate::batch::defs::TagLoc;

/// How a value is computed over one period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Agg {
    First,
    Last,
    Min,
    Max,
    /// Time-weighted average.
    Avg,
    /// Last minus first (a meter); none when the meter went back.
    Delta,
    /// A rate per hour summed over time (t/h → t, kW → kWh).
    Integral,
    /// Minutes the value was above `limit`.
    TimeAbove,
    /// Minutes the value was below `limit`.
    TimeBelow,
    /// How many times the value rose above `limit` (events: diverts,
    /// compressor starts, ammonia alarms).
    CountAbove,
}

/// How a derived figure is computed from two values `of: [a, b]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    /// `a / b × scale` (consumption per tonne, yield).
    Ratio,
    /// `100 × (a − b) / a` (refining loss, FFA reduction).
    PctDrop,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValueDef {
    pub id: String,
    pub name: String,
    pub unit: String,
    pub agg: Agg,
    pub limit: Option<f64>,
    pub scale: f64,
    pub decimals: i64,
    /// `None` when the tag the definition names does not exist.
    pub tag: Option<TagLoc>,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DerivedDef {
    pub name: String,
    pub unit: String,
    pub op: Op,
    pub a: String,
    pub b: String,
    pub scale: f64,
    pub decimals: i64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Shift {
    pub name: String,
    /// Minutes after local midnight.
    pub start_min: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LineDef {
    pub line: String,
    pub kind: String,
    /// Sorted by start; the production day starts with the first.
    pub shifts: Vec<Shift>,
    pub running: Option<TagLoc>,
    pub values: Vec<ValueDef>,
    pub derived: Vec<DerivedDef>,
}

impl LineDef {
    /// Minutes after local midnight the production day starts.
    pub fn day_start_min(&self) -> i64 {
        self.shifts.first().map_or(0, |s| s.start_min)
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Defs {
    pub lines: Vec<LineDef>,
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
struct RawValue {
    #[serde(default)]
    id: Option<String>,
    name: String,
    tag: String,
    #[serde(default = "avg")]
    agg: Agg,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    limit: Option<f64>,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    decimals: Option<i64>,
}

fn avg() -> Agg {
    Agg::Avg
}

#[derive(Deserialize)]
struct RawDerived {
    name: String,
    op: Op,
    of: Vec<String>,
    #[serde(default)]
    unit: String,
    #[serde(default)]
    scale: Option<f64>,
    #[serde(default)]
    decimals: Option<i64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawShift {
    Start(String),
    Named { name: String, start: String },
}

#[derive(Deserialize)]
struct RawLine {
    line: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    shifts: Vec<RawShift>,
    #[serde(default)]
    running: Option<String>,
    #[serde(default)]
    values: Vec<RawValue>,
    #[serde(default)]
    derived: Vec<RawDerived>,
}

/// `HH:MM` → minutes after midnight.
pub fn parse_clock(s: &str) -> Option<i64> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
}

fn loc_of(ds: &DataSource) -> Option<TagLoc> {
    let (device, metric) = voltrus::alarm_eval::cache_location(ds)?;
    Some(TagLoc {
        reference: format!("{}/{}", ds.device_id, ds.key),
        device,
        metric,
        decimals: ds.decimals,
    })
}

/// Read every production line from `sources`. A definition that cannot be
/// read, or that names a tag or value that does not exist, is reported in
/// `warnings` (the rest still counts).
pub fn read(sources: &[DataSource]) -> Defs {
    let by_ref = |r: &str| -> Option<&DataSource> {
        let (device, key) = r.split_once('/')?;
        sources
            .iter()
            .find(|d| d.device_id == device && d.key == key)
    };
    let mut out = Defs::default();
    for ds in sources {
        let Ok(cfg) = serde_json::from_str::<serde_json::Value>(&ds.source_config) else {
            continue;
        };
        let Some(raw) = cfg.get("production") else {
            continue;
        };
        let raw: RawLine = match serde_json::from_value(raw.clone()) {
            Ok(r) => r,
            Err(e) => {
                out.warnings.push(format!(
                    "{}/{}: production definition not readable: {e}",
                    ds.device_id, ds.key
                ));
                continue;
            }
        };
        let mut shifts = Vec::new();
        for (i, s) in raw.shifts.iter().enumerate() {
            let (name, start) = match s {
                RawShift::Start(start) => (format!("Shift {}", i + 1), start),
                RawShift::Named { name, start } => (name.clone(), start),
            };
            match parse_clock(start) {
                Some(start_min) => shifts.push(Shift { name, start_min }),
                None => out.warnings.push(format!(
                    "{}: shift '{name}' start '{start}' is not HH:MM",
                    raw.line
                )),
            }
        }
        if shifts.is_empty() {
            shifts.push(Shift {
                name: "Day".into(),
                start_min: 0,
            });
        }
        shifts.sort_by_key(|s| s.start_min);
        shifts.dedup_by_key(|s| s.start_min);
        let running = raw.running.as_deref().and_then(|r| {
            let found = by_ref(r).and_then(loc_of);
            if found.is_none() {
                out.warnings
                    .push(format!("{}: running tag {r} not found", raw.line));
            }
            found
        });
        let mut values: Vec<ValueDef> = Vec::new();
        for (i, v) in raw.values.into_iter().enumerate() {
            let found = by_ref(&v.tag);
            if found.is_none() {
                out.warnings.push(format!(
                    "{}: value '{}': tag {} not found",
                    raw.line, v.name, v.tag
                ));
            }
            if matches!(v.agg, Agg::TimeAbove | Agg::TimeBelow) && v.limit.is_none() {
                out.warnings
                    .push(format!("{}: value '{}' needs a limit", raw.line, v.name));
            }
            let unit = match v.agg {
                Agg::TimeAbove | Agg::TimeBelow => v.unit.unwrap_or_else(|| "min".into()),
                _ => v
                    .unit
                    .or_else(|| found.map(|d| d.unit.clone()))
                    .unwrap_or_default(),
            };
            values.push(ValueDef {
                id: v.id.unwrap_or_else(|| format!("v{i}")),
                decimals: v
                    .decimals
                    .or_else(|| found.map(|d| d.decimals))
                    .unwrap_or(1),
                name: v.name,
                unit,
                agg: v.agg,
                limit: v.limit,
                scale: v.scale.unwrap_or(1.0),
                tag: found.and_then(loc_of),
                reference: v.tag,
            });
        }
        let mut derived = Vec::new();
        for d in raw.derived {
            let [a, b] = d.of.as_slice() else {
                out.warnings.push(format!(
                    "{}: derived '{}' needs two values in 'of'",
                    raw.line, d.name
                ));
                continue;
            };
            for id in [a, b] {
                if !values.iter().any(|v| &v.id == id) {
                    out.warnings.push(format!(
                        "{}: derived '{}' names no value '{id}'",
                        raw.line, d.name
                    ));
                }
            }
            derived.push(DerivedDef {
                name: d.name,
                unit: d.unit,
                op: d.op,
                a: a.clone(),
                b: b.clone(),
                scale: d.scale.unwrap_or(1.0),
                decimals: d.decimals.unwrap_or(2),
            });
        }
        out.lines.push(LineDef {
            line: raw.line,
            kind: raw.kind,
            shifts,
            running,
            values,
            derived,
        });
    }
    out.lines.sort_by(|a, b| a.line.cmp(&b.line));
    out
}
