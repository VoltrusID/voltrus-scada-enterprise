//! Production reports (Integrator): shift and daily figures of a continuous
//! line, read from the historian (spec: `docs/enterprise/production-reports.md`).
//!
//! A line is declared on one of its tags in core: `source_config.production`
//! names the line, its shifts, a running tag and the values to compute per
//! shift (integrals of flows, averages, worst values, minutes past a limit),
//! plus figures derived from them (loss, yield, consumption per tonne); see
//! core `docs/templates.md`. The physical refinery template ships with one.
//! It is the continuous-process twin of [`crate::batch`]: same licence, same
//! day picker, CSV and PDF.
//!
//! * [`defs`]: the line definitions, read from the tag list.
//! * [`report`]: periods (shifts and the production day) and their values.
//! * [`pdf`]: the daily report and the shift report as PDF.
//! * [`handlers`]: REST API under `/api/v1/production`.

pub mod defs;
pub mod handlers;
pub mod pdf;
pub mod report;

#[cfg(test)]
mod tests;
