//! Batch reports (Integrator): per-batch records and a daily summary of batch
//! equipment, read from the historian (spec: `docs/enterprise/batch-reports.md`).
//!
//! A unit is declared on its step tag in core: `source_config.batch` names
//! the unit, its step names, the step a batch starts with, the batch number
//! tag and the values to aggregate per batch (core `docs/templates.md`). Meters
//! with `source_config.report.daily` add the day's consumption. The industry
//! templates (dry fractionation first) ship with these definitions.
//!
//! * [`defs`]: the definitions, read from the tag list.
//! * [`report`]: batches found in the step tag's history, values aggregated.
//! * [`pdf`]: the daily report and the single batch record as PDF.
//! * [`handlers`]: REST API under `/api/v1/batch`.
//!
//! Licensing: like energy per order, Integrator and Enterprise.

pub mod defs;
pub mod handlers;
pub mod pdf;
pub mod report;

#[cfg(test)]
mod tests;
