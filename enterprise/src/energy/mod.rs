//! Voltrus Energy: PLN electricity bill shadowing (spec `product-specs/voltrus-energy.md`, 3.1 and 3.2).
//!
//! * [`tariff`]: sites, PLN tariffs (data, with the 2025 rates as defaults), WBP windows, local time.
//! * [`counter`]: hourly kWh/kVArh from cumulative counters (rollover, resets, gaps).
//! * [`job`]: the hourly job writing `energy_hour`, the PF / WBP-load alarms and the daily summary.
//! * [`bill`], [`report`]: the shadow bill, month-end projection, daily breakdown, reconciliation.
//! * [`handlers`]: REST API under `/api/v1/energy`.
//! * [`orders`]: energy per work order (allocation, TOU cost, reports).
//!
//! Licensing: the core has no `energy` flag yet, so the feature follows the
//! Integrator tier (spec §6 option A requires Integrator).

pub mod bill;
pub mod counter;
pub mod handlers;
pub mod job;
pub mod orders;
pub mod report;
pub mod store;
pub mod tariff;

#[cfg(test)]
mod tests;

use voltrus::license::LicenseTier;

/// The energy tables (PLN bill shadow and energy per work order).
pub(crate) fn ensure_schema(c: &rusqlite::Connection) -> rusqlite::Result<()> {
    store::ensure_schema(c)?;
    orders::ensure_schema(c)
}

/// Whether the licence covers Voltrus Energy: Integrator or Enterprise.
pub fn licensed(tier: LicenseTier) -> bool {
    tier != LicenseTier::Community
}
