//! Energy per work order (spec: `docs/enterprise/energy-per-order.md`).
//!
//! * [`ingest`]: work-order context from any source as events, folded into
//!   running segments and quantities; CSV import.
//! * [`mes`], [`plc`]: the Voltrus MES webhook and the PLC tag watcher.
//! * [`tou`]: time-of-use tariffs for any country (PLN LWBP/WBP preset).
//! * [`alloc`]: meter energy allocated to orders, paused, changeover and idle.
//! * [`report`], [`pdf`]: the per-order report, CSV and PDF.
//! * [`handlers`]: REST API under `/api/v1/energy/orders`.
//! * [`demo`]: an invented bottling plant for the live demo.
//!
//! Licensing: like the PLN bill, Integrator and Enterprise.

pub mod alloc;
pub mod demo;
pub mod handlers;
pub mod ingest;
pub mod mes;
pub mod pdf;
pub mod plc;
pub mod report;
pub mod store;
pub mod tou;

#[cfg(test)]
mod tests;

pub(crate) use store::ensure_schema;

/// Background tasks: the PLC watcher and the demo ticker.
pub fn spawn() {
    plc::spawn();
    demo::spawn();
}
