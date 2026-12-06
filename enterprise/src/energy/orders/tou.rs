//! Time-of-use tariffs for energy per work order, for any country.
//!
//! A tariff is a list of bands (price per kWh), each with the local time
//! windows it applies in. Exactly one band has no windows: the base band,
//! used whenever no other window matches. Windows can be limited to days of
//! the week and may cross midnight. PLN's LWBP/WBP is the preset
//! [`TouTariff::pln_i3`]: LWBP is the base band, WBP 18:00-22:00 at K × LWBP.
//!
//! Time zones are fixed offsets (see [`LocalClock`]): no daylight saving and
//! no public holiday calendar yet.

use serde::{Deserialize, Serialize};

use crate::energy::tariff::{Golongan, LocalClock, TariffValues};

/// A time window in local time, `HH:MM` to `HH:MM`. `end` before `start`
/// crosses midnight; `24:00` is midnight at the end of the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TouWindow {
    pub start: String,
    pub end: String,
    /// ISO weekdays the window starts on (1 = Monday … 7 = Sunday). Empty: every day.
    #[serde(default)]
    pub days: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TouBand {
    /// Short name printed on reports (`LWBP`, `WBP`, `peak`, `off-peak`).
    pub name: String,
    /// Price per kWh in the tariff's currency.
    pub rate: f64,
    /// Where the band applies. Empty: the base band.
    #[serde(default)]
    pub windows: Vec<TouWindow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TouTariff {
    #[serde(default)]
    pub id: i64,
    pub name: String,
    /// ISO 4217 code or any short label (`IDR`, `EUR`).
    pub currency: String,
    /// `Asia/Jakarta`, `UTC`, `+01:00` … (whole-hour fixed offsets).
    pub timezone: String,
    pub bands: Vec<TouBand>,
    #[serde(default)]
    pub note: String,
}

fn parse_minutes(s: &str) -> Result<u32, String> {
    let bad = || format!("'{s}' is not a time (HH:MM)");
    let (h, m) = s.trim().split_once(':').ok_or_else(bad)?;
    let h: u32 = h.parse().map_err(|_| bad())?;
    let m: u32 = m.parse().map_err(|_| bad())?;
    if m > 59 || h > 24 || (h == 24 && m != 0) {
        return Err(bad());
    }
    Ok(h * 60 + m)
}

impl TouWindow {
    fn minutes(&self) -> Result<(u32, u32), String> {
        Ok((parse_minutes(&self.start)?, parse_minutes(&self.end)?))
    }

    /// Whether local minute-of-week position (`weekday` 1-7, `minute` 0-1439)
    /// is inside the window.
    fn contains(&self, weekday: u8, minute: u32) -> bool {
        let Ok((s, e)) = self.minutes() else {
            return false;
        };
        let (s, e) = (s % 1440, e % 1440);
        let day_ok = |d: u8| self.days.is_empty() || self.days.contains(&d);
        if s < e {
            day_ok(weekday) && minute >= s && minute < e
        } else {
            // Crosses midnight: the evening part belongs to the start day, the
            // morning part to the day before.
            let prev = if weekday == 1 { 7 } else { weekday - 1 };
            (day_ok(weekday) && minute >= s) || (day_ok(prev) && minute < e)
        }
    }
}

impl TouTariff {
    pub fn clock(&self) -> LocalClock {
        LocalClock::parse(&self.timezone).unwrap_or(LocalClock { offset_secs: 0 })
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() || self.name.len() > 120 {
            return Err("tariff name is required (at most 120 characters)".into());
        }
        if self.currency.trim().is_empty() || self.currency.len() > 12 {
            return Err("currency is required (at most 12 characters)".into());
        }
        LocalClock::parse(&self.timezone)?;
        if self.bands.is_empty() || self.bands.len() > 12 {
            return Err("a tariff has 1 to 12 bands".into());
        }
        let base = self.bands.iter().filter(|b| b.windows.is_empty()).count();
        if base != 1 {
            return Err("exactly one band must have no time windows (the base band)".into());
        }
        let mut names = std::collections::HashSet::new();
        for b in &self.bands {
            if b.name.trim().is_empty() || b.name.len() > 40 {
                return Err("every band needs a name (at most 40 characters)".into());
            }
            if !names.insert(b.name.trim().to_lowercase()) {
                return Err(format!("band '{}' is listed twice", b.name));
            }
            if !(b.rate.is_finite() && b.rate >= 0.0 && b.rate < 1e9) {
                return Err(format!("band '{}': rate must be zero or positive", b.name));
            }
            if b.windows.len() > 16 {
                return Err(format!("band '{}': at most 16 windows", b.name));
            }
            for w in &b.windows {
                let (s, e) = w.minutes()?;
                if s % 1440 == e % 1440 {
                    return Err(format!("window {}-{} is empty", w.start, w.end));
                }
                if w.days.iter().any(|d| !(1..=7).contains(d)) {
                    return Err("window days are 1 (Monday) to 7 (Sunday)".into());
                }
            }
        }
        if self.note.len() > 500 {
            return Err("note is too long".into());
        }
        Ok(())
    }

    /// The band in force at UTC instant `ts`: the first band with a matching
    /// window, else the base band.
    pub fn band_at(&self, ts: i64) -> &TouBand {
        let clock = self.clock();
        let local = ts + clock.offset_secs;
        let minute = (local.rem_euclid(86_400) / 60) as u32;
        // 1970-01-01 was a Thursday (ISO 4).
        let weekday = ((local.div_euclid(86_400) + 3).rem_euclid(7) + 1) as u8;
        self.bands
            .iter()
            .find(|b| b.windows.iter().any(|w| w.contains(weekday, minute)))
            .or_else(|| self.bands.iter().find(|b| b.windows.is_empty()))
            .unwrap_or(&self.bands[0])
    }

    /// Every instant in `[from, to)` where the band can change (window edges
    /// on each local day), sorted. Extra points are harmless.
    pub fn boundaries(&self, from: i64, to: i64) -> Vec<i64> {
        let clock = self.clock();
        let mut edges: Vec<u32> = self
            .bands
            .iter()
            .flat_map(|b| b.windows.iter())
            .filter_map(|w| w.minutes().ok())
            .flat_map(|(s, e)| [s % 1440, e % 1440])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        let mut out = Vec::new();
        if edges.is_empty() {
            return out;
        }
        let first_day = (from + clock.offset_secs).div_euclid(86_400);
        let last_day = (to + clock.offset_secs).div_euclid(86_400);
        for day in first_day..=last_day {
            let midnight = day * 86_400 - clock.offset_secs;
            for m in &edges {
                let t = midnight + *m as i64 * 60;
                if t > from && t < to {
                    out.push(t);
                }
            }
        }
        out
    }

    /// PLN I-3/TM preset from a PLN tariff row: LWBP base band, WBP
    /// 18:00-22:00 every day at K × LWBP (I-4: its WBP rate).
    pub fn from_pln(values: &TariffValues, windows: &[(String, String)]) -> TouTariff {
        TouTariff {
            id: 0,
            name: format!("PLN {}", values.golongan.as_str()),
            currency: "IDR".into(),
            timezone: "Asia/Jakarta".into(),
            bands: vec![
                TouBand {
                    name: "LWBP".into(),
                    rate: values.rate_lwbp,
                    windows: Vec::new(),
                },
                TouBand {
                    name: "WBP".into(),
                    rate: values.wbp_rate(),
                    windows: windows
                        .iter()
                        .map(|(s, e)| TouWindow {
                            start: s.clone(),
                            end: e.clone(),
                            days: Vec::new(),
                        })
                        .collect(),
                },
            ],
            note: "PLN 2025 rate, energy charge only (no demand charge, kVArh, PPJ or PPN)".into(),
        }
    }

    pub fn pln_i3() -> TouTariff {
        Self::from_pln(
            &TariffValues::defaults(Golongan::I3),
            &[("18:00".into(), "22:00".into())],
        )
    }

    /// One price around the clock.
    pub fn flat(currency: &str, rate: f64) -> TouTariff {
        TouTariff {
            id: 0,
            name: "Flat rate".into(),
            currency: currency.into(),
            timezone: "UTC".into(),
            bands: vec![TouBand {
                name: "flat".into(),
                rate,
                windows: Vec::new(),
            }],
            note: String::new(),
        }
    }

    /// Example of a three-band weekday tariff (the shape used in much of Europe
    /// and Asia); rates are placeholders to edit.
    pub fn three_band_example() -> TouTariff {
        let wd = vec![1, 2, 3, 4, 5];
        TouTariff {
            id: 0,
            name: "Peak / shoulder / off-peak (example)".into(),
            currency: "EUR".into(),
            timezone: "+01:00".into(),
            bands: vec![
                TouBand {
                    name: "off-peak".into(),
                    rate: 0.12,
                    windows: Vec::new(),
                },
                TouBand {
                    name: "peak".into(),
                    rate: 0.28,
                    windows: vec![TouWindow {
                        start: "17:00".into(),
                        end: "20:00".into(),
                        days: wd.clone(),
                    }],
                },
                TouBand {
                    name: "shoulder".into(),
                    rate: 0.19,
                    windows: vec![TouWindow {
                        start: "07:00".into(),
                        end: "23:00".into(),
                        days: wd,
                    }],
                },
            ],
            note: "Example only: enter your supplier's rates".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-11-02 00:00 WIB (a Monday) in UTC.
    const MON: i64 = 1_793_552_400;

    #[test]
    fn pln_preset_is_wbp_from_18_to_22_wib() {
        let t = TouTariff::pln_i3();
        t.validate().unwrap();
        assert_eq!(t.band_at(MON + 17 * 3600 + 3599).name, "LWBP");
        assert_eq!(t.band_at(MON + 18 * 3600).name, "WBP");
        assert_eq!(t.band_at(MON + 21 * 3600 + 59 * 60).name, "WBP");
        assert_eq!(t.band_at(MON + 22 * 3600).name, "LWBP");
        assert!((t.band_at(MON + 19 * 3600).rate - 1035.78 * 1.4).abs() < 1e-9);
        let b = t.boundaries(MON, MON + 86_400);
        assert_eq!(b, vec![MON + 18 * 3600, MON + 22 * 3600]);
    }

    #[test]
    fn weekday_windows_and_first_match_wins() {
        let t = TouTariff::three_band_example();
        t.validate().unwrap();
        // MON is 00:00 WIB = 18:00 UTC Sunday = 18:00 +01:00 ... compute in +01:00:
        // +01:00 local = UTC + 1h. Use a Monday 18:00 +01:00 = 17:00 UTC.
        let clock = t.clock();
        let monday_local_midnight = {
            // find a Monday: 2026-11-02 00:00 +01:00
            let utc_midnight = 1_793_577_600; // 2026-11-02 00:00 UTC
            utc_midnight - clock.offset_secs
        };
        assert_eq!(t.band_at(monday_local_midnight + 18 * 3600).name, "peak");
        assert_eq!(t.band_at(monday_local_midnight + 8 * 3600).name, "shoulder");
        assert_eq!(t.band_at(monday_local_midnight + 3 * 3600).name, "off-peak");
        // Saturday: off-peak all day.
        let sat = monday_local_midnight + 5 * 86_400;
        assert_eq!(t.band_at(sat + 18 * 3600).name, "off-peak");
    }

    #[test]
    fn a_window_across_midnight_belongs_to_its_start_day() {
        let mut t = TouTariff::flat("IDR", 1.0);
        t.timezone = "UTC".into();
        t.bands.push(TouBand {
            name: "night".into(),
            rate: 0.5,
            windows: vec![TouWindow {
                start: "22:00".into(),
                end: "06:00".into(),
                days: vec![5], // Friday night only
            }],
        });
        t.validate().unwrap();
        let fri = 1_793_577_600 + 4 * 86_400; // 2026-11-06 00:00 UTC, Friday
        assert_eq!(t.band_at(fri + 23 * 3600).name, "night");
        assert_eq!(t.band_at(fri + 86_400 + 5 * 3600).name, "night"); // Sat 05:00
        assert_eq!(t.band_at(fri + 5 * 3600).name, "flat"); // Fri 05:00: Thursday night
    }

    #[test]
    fn validation_requires_one_base_band() {
        let mut t = TouTariff::pln_i3();
        t.bands[0].windows = t.bands[1].windows.clone();
        assert!(t.validate().is_err());
        let mut t = TouTariff::pln_i3();
        t.bands[1].windows[0].end = "18:00".into();
        assert!(t.validate().is_err());
    }
}
