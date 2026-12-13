//! Batch unit and meter definitions, read from the tags' `source_config`.

use serde::{Deserialize, Serialize};
use voltrus::models::DataSource;

/// How a value is reduced over one batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Agg {
    First,
    Last,
    Min,
    Max,
    Avg,
    /// Last minus first (a meter or counter).
    Delta,
}

/// How a per-batch value is reduced over the day's batches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Daily {
    Sum,
    Avg,
    Min,
    Max,
}

/// Where a tag's samples are kept in the historian.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TagLoc {
    /// `device/key` as projects name it.
    pub reference: String,
    pub device: String,
    pub metric: String,
    pub decimals: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ValueDef {
    pub name: String,
    pub unit: String,
    pub agg: Agg,
    pub daily: Daily,
    /// `None` when the tag the definition names does not exist.
    pub tag: Option<TagLoc>,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UnitDef {
    pub unit: String,
    pub kind: String,
    /// Step names by step value (0 is usually idle).
    pub steps: Vec<String>,
    pub start_step: f64,
    pub step: TagLoc,
    pub number: Option<TagLoc>,
    pub values: Vec<ValueDef>,
}

impl UnitDef {
    pub fn step_name(&self, v: f64) -> String {
        let i = v.round();
        if i >= 0.0 && (i as usize) < self.steps.len() && (v - i).abs() < 1e-6 {
            self.steps[i as usize].clone()
        } else {
            format!("Step {v}")
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MeterDef {
    pub label: String,
    pub unit: String,
    pub tag: TagLoc,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Defs {
    pub units: Vec<UnitDef>,
    pub meters: Vec<MeterDef>,
    pub warnings: Vec<String>,
}

#[derive(Deserialize)]
struct RawValue {
    name: String,
    tag: String,
    #[serde(default = "last")]
    agg: Agg,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default = "avg")]
    daily: Daily,
}

fn last() -> Agg {
    Agg::Last
}

fn avg() -> Daily {
    Daily::Avg
}

#[derive(Deserialize)]
struct RawUnit {
    unit: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    steps: Vec<String>,
    #[serde(default = "one")]
    start_step: f64,
    #[serde(default)]
    number: Option<String>,
    #[serde(default)]
    values: Vec<RawValue>,
}

fn one() -> f64 {
    1.0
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

/// Read every batch unit and daily meter from `sources`. A definition that
/// cannot be read, or that names a tag that does not exist, is reported in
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
        if let Some(raw) = cfg.get("batch") {
            let raw: RawUnit = match serde_json::from_value(raw.clone()) {
                Ok(r) => r,
                Err(e) => {
                    out.warnings.push(format!(
                        "{}/{}: batch definition not readable: {e}",
                        ds.device_id, ds.key
                    ));
                    continue;
                }
            };
            let Some(step) = loc_of(ds) else { continue };
            let number = raw.number.as_deref().and_then(|r| {
                let found = by_ref(r).and_then(loc_of);
                if found.is_none() {
                    out.warnings
                        .push(format!("{}: batch number tag {r} not found", raw.unit));
                }
                found
            });
            let values = raw
                .values
                .into_iter()
                .map(|v| {
                    let found = by_ref(&v.tag);
                    if found.is_none() {
                        out.warnings.push(format!(
                            "{}: value '{}': tag {} not found",
                            raw.unit, v.name, v.tag
                        ));
                    }
                    ValueDef {
                        unit: v
                            .unit
                            .or_else(|| found.map(|d| d.unit.clone()))
                            .unwrap_or_default(),
                        name: v.name,
                        agg: v.agg,
                        daily: v.daily,
                        tag: found.and_then(loc_of),
                        reference: v.tag,
                    }
                })
                .collect();
            out.units.push(UnitDef {
                unit: raw.unit,
                kind: raw.kind,
                steps: raw.steps,
                start_step: raw.start_step,
                step,
                number,
                values,
            });
        }
        if let Some(rep) = cfg.get("report")
            && rep.get("daily").and_then(|v| v.as_str()) == Some("delta")
            && let Some(tag) = loc_of(ds)
        {
            out.meters.push(MeterDef {
                label: rep
                    .get("label")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| ds.name.clone()),
                unit: ds.unit.clone(),
                tag,
            });
        }
    }
    out.units.sort_by(|a, b| a.unit.cmp(&b.unit));
    out
}
