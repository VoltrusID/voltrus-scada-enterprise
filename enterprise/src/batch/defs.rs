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
    /// Names by value (a code the PLC writes: the object a CIP run cleaned).
    pub names: Vec<String>,
}

/// One limit of a check: the tag must stay at or above `min` (or at or below
/// `max`); a limit can be a number or another tag (the active program's value).
#[derive(Debug, Clone, Serialize)]
pub struct ConditionDef {
    pub name: String,
    pub unit: String,
    pub decimals: i64,
    pub tag: Option<TagLoc>,
    pub reference: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub min_tag: Option<TagLoc>,
    pub max_tag: Option<TagLoc>,
}

/// Whether a check must run in every batch.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Required {
    Always,
    Never,
    /// Required when this tag reads 1 (≥ 0.5) during the batch (the program
    /// includes the step).
    When(TagLoc),
}

/// A food-safety check of one step (a CIP phase): every condition met for
/// at least the hold time (temperature × time × concentration).
#[derive(Debug, Clone, Serialize)]
pub struct CheckDef {
    pub name: String,
    pub step: f64,
    /// Seconds the conditions must hold; `hold_tag` (minutes) wins when set.
    pub hold_secs: Option<f64>,
    pub hold_tag: Option<TagLoc>,
    /// Count only the longest unbroken stretch (default: all the time the
    /// conditions held during the step).
    pub continuous: bool,
    pub required: Required,
    pub conditions: Vec<ConditionDef>,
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
    /// What one batch is called ("CIP run", "Divert"); default "Batch".
    pub title: String,
    /// The report's title for this kind ("Daily CIP summary").
    pub report_title: Option<String>,
    pub checks: Vec<CheckDef>,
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
    #[serde(default)]
    names: Vec<String>,
}

#[derive(Deserialize)]
struct RawCondition {
    #[serde(default)]
    name: Option<String>,
    tag: String,
    #[serde(default)]
    min: Option<f64>,
    #[serde(default)]
    max: Option<f64>,
    #[serde(default)]
    min_tag: Option<String>,
    #[serde(default)]
    max_tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawRequired {
    Flag(bool),
    Tag(String),
}

#[derive(Deserialize)]
struct RawCheck {
    name: String,
    step: f64,
    #[serde(default)]
    hold_min: Option<f64>,
    #[serde(default)]
    hold_tag: Option<String>,
    #[serde(default)]
    continuous: bool,
    #[serde(default)]
    required: Option<RawRequired>,
    #[serde(default)]
    conditions: Vec<RawCondition>,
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
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    report_title: Option<String>,
    #[serde(default)]
    checks: Vec<RawCheck>,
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
                        names: v.names,
                    }
                })
                .collect();
            let mut find = |what: &str, r: &str| -> Option<TagLoc> {
                let found = by_ref(r).and_then(loc_of);
                if found.is_none() {
                    out.warnings
                        .push(format!("{}: {what}: tag {r} not found", raw.unit));
                }
                found
            };
            let checks = raw
                .checks
                .into_iter()
                .map(|c| {
                    let conditions =
                        c.conditions
                            .into_iter()
                            .map(|k| {
                                let ds = by_ref(&k.tag);
                                ConditionDef {
                                    name: k.name.unwrap_or_else(|| {
                                        ds.map(|d| d.name.clone()).unwrap_or_else(|| k.tag.clone())
                                    }),
                                    unit: ds.map(|d| d.unit.clone()).unwrap_or_default(),
                                    decimals: ds.map_or(1, |d| d.decimals),
                                    tag: find(&format!("check '{}'", c.name), &k.tag),
                                    min: k.min,
                                    max: k.max,
                                    min_tag: k.min_tag.as_deref().and_then(|r| {
                                        find(&format!("check '{}' limit", c.name), r)
                                    }),
                                    max_tag: k.max_tag.as_deref().and_then(|r| {
                                        find(&format!("check '{}' limit", c.name), r)
                                    }),
                                    reference: k.tag,
                                }
                            })
                            .collect();
                    CheckDef {
                        hold_secs: c.hold_min.map(|m| m * 60.0),
                        hold_tag: c
                            .hold_tag
                            .as_deref()
                            .and_then(|r| find(&format!("check '{}' hold", c.name), r)),
                        continuous: c.continuous,
                        required: match c.required {
                            None | Some(RawRequired::Flag(true)) => Required::Always,
                            Some(RawRequired::Flag(false)) => Required::Never,
                            Some(RawRequired::Tag(r)) => {
                                match find(&format!("check '{}' required", c.name), &r) {
                                    Some(t) => Required::When(t),
                                    None => Required::Always,
                                }
                            }
                        },
                        step: c.step,
                        name: c.name,
                        conditions,
                    }
                })
                .collect();
            out.units.push(UnitDef {
                title: raw.title.unwrap_or_else(|| "Batch".into()),
                report_title: raw.report_title,
                unit: raw.unit,
                kind: raw.kind,
                steps: raw.steps,
                start_step: raw.start_step,
                step,
                number,
                values,
                checks,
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
