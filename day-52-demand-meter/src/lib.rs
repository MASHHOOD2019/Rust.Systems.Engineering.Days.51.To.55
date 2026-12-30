//! Fixed-point industrial demand meter.
//!
//! A factory electricity bill is not just kilowatt-hours. Utilities
//! also charge for the highest average demand over a metering interval
//! (typically 15 or 30 minutes) and price energy by time of use, so one
//! badly staggered machine start can set the demand charge for the
//! whole month. This meter computes exactly those quantities from
//! power samples, in integer arithmetic only:
//!
//! * power is integer watts (milli-kW), energy is watt-seconds kept
//!   doubled (`x2`) so trapezoidal integration never rounds;
//! * intervals are split at tariff-window and demand-block boundaries,
//!   so energy is never billed in the wrong window;
//! * sampling gaps are not integrated across: unknown consumption is
//!   reported as gap seconds, never invented;
//! * money is integer minor units, rounded half-up once, at the end.

use std::collections::BTreeMap;
use std::fmt;

pub const DEMAND_BLOCK_SECS: i64 = 900; // 15-minute demand interval
const SECS_PER_DAY: i64 = 86_400;
const WS_PER_KWH_X2: u128 = 2 * 3_600_000; // doubled watt-seconds per kWh

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeterError {
    NonMonotonic { last: i64, got: i64 },
    NegativePower { watts: i64 },
    PowerAboveCapacity { watts: i64, capacity_watts: i64 },
    InvalidTariff(String),
}

impl fmt::Display for MeterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NonMonotonic { last, got } => {
                write!(f, "sample time {got} is not after last sample {last}")
            }
            Self::NegativePower { watts } => write!(f, "negative power {watts} W"),
            Self::PowerAboveCapacity { watts, capacity_watts } => {
                write!(f, "power {watts} W exceeds capacity {capacity_watts} W")
            }
            Self::InvalidTariff(msg) => write!(f, "invalid tariff: {msg}"),
        }
    }
}

impl std::error::Error for MeterError {}

/// One time-of-use window, minutes from local midnight, [start, end).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TariffWindow {
    pub name: String,
    pub start_minute: u32,
    pub end_minute: u32,
    /// Price per kWh in minor currency units (e.g. paisa/cents).
    pub rate_minor_per_kwh: u64,
}

#[derive(Debug, Clone)]
pub struct Tariff {
    pub windows: Vec<TariffWindow>,
    /// Demand charge per kW of peak interval demand, minor units.
    pub demand_rate_minor_per_kw: u64,
    /// UTC offset of local time in seconds, for window lookup.
    pub tz_offset_secs: i64,
}

impl Tariff {
    pub fn validate(&self) -> Result<(), MeterError> {
        if self.windows.is_empty() {
            return Err(MeterError::InvalidTariff("no windows".into()));
        }
        let mut covered = [false; 1440];
        for w in &self.windows {
            if w.start_minute >= w.end_minute || w.end_minute > 1440 {
                return Err(MeterError::InvalidTariff(format!(
                    "window {} has bad range {}-{}",
                    w.name, w.start_minute, w.end_minute
                )));
            }
            for m in w.start_minute..w.end_minute {
                if covered[m as usize] {
                    return Err(MeterError::InvalidTariff(format!(
                        "minute {m} covered twice"
                    )));
                }
                covered[m as usize] = true;
            }
        }
        if covered.iter().any(|c| !c) {
            return Err(MeterError::InvalidTariff(
                "windows do not cover the full day".into(),
            ));
        }
        Ok(())
    }

    fn window_at(&self, ts_secs: i64) -> &TariffWindow {
        let local = (ts_secs + self.tz_offset_secs).rem_euclid(SECS_PER_DAY);
        let minute = (local / 60) as u32;
        self.windows
            .iter()
            .find(|w| minute >= w.start_minute && minute < w.end_minute)
            .expect("validated tariff covers every minute")
    }

    /// Next timestamp at which the active window changes.
    fn next_boundary(&self, ts_secs: i64) -> i64 {
        let w = self.window_at(ts_secs);
        let local = ts_secs + self.tz_offset_secs;
        let day_start = local - local.rem_euclid(SECS_PER_DAY);
        day_start + i64::from(w.end_minute) * 60 - self.tz_offset_secs
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bill {
    /// Energy per tariff window, milli-kWh (rounded half-up for display;
    /// cost uses the exact watt-seconds).
    pub energy_milli_kwh_by_window: BTreeMap<String, u64>,
    pub total_milli_kwh: u64,
    /// Highest 15-minute average demand, milli-kW.
    pub peak_demand_milli_kw: u64,
    pub peak_block_start: Option<i64>,
    /// Average demand over metered (non-gap) time, milli-kW.
    pub average_demand_milli_kw: u64,
    /// Load factor x1000: average / peak. 1000 = perfectly flat.
    pub load_factor_milli: u64,
    pub energy_cost_minor: u64,
    pub demand_cost_minor: u64,
    pub gap_seconds: u64,
    pub metered_seconds: u64,
}

pub struct DemandMeter {
    tariff: Tariff,
    capacity_watts: i64,
    max_gap_secs: i64,
    last: Option<(i64, i64)>, // (ts, watts)
    energy_x2_ws_by_window: BTreeMap<String, u128>,
    block_energy_x2_ws: BTreeMap<i64, u128>,
    gap_seconds: u64,
    metered_seconds: u64,
}

impl DemandMeter {
    pub fn new(
        tariff: Tariff,
        capacity_watts: i64,
        max_gap_secs: i64,
    ) -> Result<Self, MeterError> {
        tariff.validate()?;
        if capacity_watts <= 0 || max_gap_secs <= 0 {
            return Err(MeterError::InvalidTariff(
                "capacity and max gap must be positive".into(),
            ));
        }
        Ok(Self {
            tariff,
            capacity_watts,
            max_gap_secs,
            last: None,
            energy_x2_ws_by_window: BTreeMap::new(),
            block_energy_x2_ws: BTreeMap::new(),
            gap_seconds: 0,
            metered_seconds: 0,
        })
    }

    pub fn add_sample(&mut self, ts_secs: i64, watts: i64) -> Result<(), MeterError> {
        if watts < 0 {
            return Err(MeterError::NegativePower { watts });
        }
        if watts > self.capacity_watts {
            return Err(MeterError::PowerAboveCapacity {
                watts,
                capacity_watts: self.capacity_watts,
            });
        }
        if let Some((last_ts, last_watts)) = self.last {
            if ts_secs <= last_ts {
                return Err(MeterError::NonMonotonic {
                    last: last_ts,
                    got: ts_secs,
                });
            }
            let dt = ts_secs - last_ts;
            if dt > self.max_gap_secs {
                // Do not invent consumption across an outage in metering.
                self.gap_seconds += dt as u64;
            } else {
                self.integrate(last_ts, last_watts, ts_secs, watts);
                self.metered_seconds += dt as u64;
            }
        }
        self.last = Some((ts_secs, watts));
        Ok(())
    }

    /// Trapezoidal integration, split at tariff and demand-block
    /// boundaries. Power is linearly interpolated at split points;
    /// sub-interval energy uses exact rational arithmetic via x2 Ws.
    fn integrate(&mut self, t0: i64, w0: i64, t1: i64, w1: i64) {
        let mut t = t0;
        while t < t1 {
            let tariff_end = self.tariff.next_boundary(t);
            let block_end = (t.div_euclid(DEMAND_BLOCK_SECS) + 1) * DEMAND_BLOCK_SECS;
            let seg_end = t1.min(tariff_end).min(block_end);
            // Interpolated power at segment ends, scaled by (t1 - t0)
            // to stay exact: p(t) * span = w0*span + (w1-w0)*(t-t0).
            let span = i128::from(t1 - t0);
            let p_start = i128::from(w0) * span + i128::from(w1 - w0) * i128::from(t - t0);
            let p_end =
                i128::from(w0) * span + i128::from(w1 - w0) * i128::from(seg_end - t0);
            // energy_x2 = (p_start + p_end) * seg_len / span
            let seg_len = i128::from(seg_end - t);
            let energy_x2 = ((p_start + p_end) * seg_len / span) as u128;
            let window = self.tariff.window_at(t).name.clone();
            *self.energy_x2_ws_by_window.entry(window).or_insert(0) += energy_x2;
            let block = t.div_euclid(DEMAND_BLOCK_SECS) * DEMAND_BLOCK_SECS;
            *self.block_energy_x2_ws.entry(block).or_insert(0) += energy_x2;
            t = seg_end;
        }
    }

    pub fn bill(&self) -> Bill {
        let mut energy_milli_kwh_by_window = BTreeMap::new();
        let mut energy_cost_minor: u128 = 0;
        let mut total_x2: u128 = 0;
        for w in &self.tariff.windows {
            let x2 = self
                .energy_x2_ws_by_window
                .get(&w.name)
                .copied()
                .unwrap_or(0);
            total_x2 += x2;
            // milli-kWh = x2_ws / 7200, half-up.
            let milli = ((x2 + 3600) / 7200) as u64;
            energy_milli_kwh_by_window.insert(w.name.clone(), milli);
            // cost = kWh * rate = x2 / WS_PER_KWH_X2 * rate, half-up.
            energy_cost_minor +=
                (x2 * u128::from(w.rate_minor_per_kwh) + WS_PER_KWH_X2 / 2) / WS_PER_KWH_X2;
        }

        // Peak block demand: avg watts = (x2_ws / 2) / 900 s.
        // milli-kW equals watts, so peak_milli_kw = x2 / 1800, half-up.
        let (peak_block_start, peak_x2) = self
            .block_energy_x2_ws
            .iter()
            .max_by_key(|(_, x2)| **x2)
            .map(|(b, x2)| (Some(*b), *x2))
            .unwrap_or((None, 0));
        let peak_demand_milli_kw = ((peak_x2 + 900) / 1800) as u64;
        let demand_cost_minor = ((peak_x2
            * u128::from(self.tariff.demand_rate_minor_per_kw)
            + 900_000)
            / 1_800_000) as u64;

        let average_demand_milli_kw = if self.metered_seconds > 0 {
            // avg watts = (total_x2 / 2) / metered_seconds
            ((total_x2 + u128::from(self.metered_seconds))
                / (2 * u128::from(self.metered_seconds))) as u64
        } else {
            0
        };
        let load_factor_milli = (average_demand_milli_kw * 1000)
            .checked_div(peak_demand_milli_kw)
            .unwrap_or(0);

        Bill {
            energy_milli_kwh_by_window,
            total_milli_kwh: ((total_x2 + 3600) / 7200) as u64,
            peak_demand_milli_kw,
            peak_block_start,
            average_demand_milli_kw,
            load_factor_milli,
            energy_cost_minor: energy_cost_minor as u64,
            demand_cost_minor,
            gap_seconds: self.gap_seconds,
            metered_seconds: self.metered_seconds,
        }
    }
}

/// Energy between two cumulative register readings, handling the
/// register rolling over at its modulus (e.g. 999999 -> 000000).
/// Readings are milli-kWh; result is milli-kWh consumed.
pub fn register_delta_milli_kwh(prev: u64, curr: u64, modulus: u64) -> u64 {
    assert!(modulus > 0, "modulus must be positive");
    (curr + modulus - (prev % modulus)) % modulus
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tariff() -> Tariff {
        Tariff {
            windows: vec![
                TariffWindow {
                    name: "offpeak".into(),
                    start_minute: 0,
                    end_minute: 1080, // 00:00-18:00
                    rate_minor_per_kwh: 2000,
                },
                TariffWindow {
                    name: "peak".into(),
                    start_minute: 1080, // 18:00-24:00
                    end_minute: 1440,
                    rate_minor_per_kwh: 4000,
                },
            ],
            demand_rate_minor_per_kw: 50_000,
            tz_offset_secs: 0,
        }
    }

    fn meter() -> DemandMeter {
        DemandMeter::new(tariff(), 2_000_000, 3600).unwrap()
    }

    #[test]
    fn constant_load_one_hour() {
        let mut m = meter();
        // 100 kW for exactly one hour from midnight (offpeak).
        m.add_sample(0, 100_000).unwrap();
        m.add_sample(3600, 100_000).unwrap();
        let b = m.bill();
        assert_eq!(b.total_milli_kwh, 100_000);
        assert_eq!(b.energy_milli_kwh_by_window["offpeak"], 100_000);
        assert_eq!(b.peak_demand_milli_kw, 100_000);
        assert_eq!(b.average_demand_milli_kw, 100_000);
        assert_eq!(b.load_factor_milli, 1000);
        assert_eq!(b.energy_cost_minor, 100 * 2000);
        assert_eq!(b.demand_cost_minor, 100 * 50_000);
    }

    #[test]
    fn trapezoid_ramp_integrates_exactly() {
        let mut m = meter();
        m.add_sample(0, 0).unwrap();
        m.add_sample(3600, 200_000).unwrap(); // linear 0 -> 200 kW
        let b = m.bill();
        assert_eq!(b.total_milli_kwh, 100_000); // average 100 kW x 1 h
    }

    #[test]
    fn energy_splits_at_tariff_boundary() {
        let mut m = meter();
        // 17:30 -> 18:30 at 60 kW: 30 min offpeak + 30 min peak.
        m.add_sample(17 * 3600 + 1800, 60_000).unwrap();
        m.add_sample(18 * 3600 + 1800, 60_000).unwrap();
        let b = m.bill();
        assert_eq!(b.energy_milli_kwh_by_window["offpeak"], 30_000);
        assert_eq!(b.energy_milli_kwh_by_window["peak"], 30_000);
        assert_eq!(b.energy_cost_minor, 30 * 2000 + 30 * 4000);
    }

    #[test]
    fn peak_demand_is_block_average_not_instantaneous() {
        let mut m = meter();
        // 900 kW spike for 60 s inside one 15-min block, else 0:
        // block average = 900 * 60 / 900 = 60 kW (trapezoid edges
        // included: samples at block start/end keep it exact).
        m.add_sample(0, 0).unwrap();
        m.add_sample(420, 0).unwrap();
        m.add_sample(420 + 1, 900_000).unwrap();
        m.add_sample(480, 900_000).unwrap();
        m.add_sample(481, 0).unwrap();
        m.add_sample(900, 0).unwrap();
        let b = m.bill();
        // Energy = 900 kW x ~60 s = 15 kWh; avg over 900 s = 60 kW.
        assert!((59_000..=61_000).contains(&b.peak_demand_milli_kw));
        assert_eq!(b.peak_block_start, Some(0));
    }

    #[test]
    fn staggered_start_lowers_peak_vs_simultaneous() {
        // Same energy, different shape: simultaneous start peaks higher.
        let mut spiky = meter();
        spiky.add_sample(0, 600_000).unwrap();
        spiky.add_sample(900, 600_000).unwrap();
        spiky.add_sample(1800, 0).unwrap();
        let mut flat = meter();
        flat.add_sample(0, 300_000).unwrap();
        flat.add_sample(2700, 300_000).unwrap();
        assert!(spiky.bill().peak_demand_milli_kw > flat.bill().peak_demand_milli_kw);
        assert!(flat.bill().load_factor_milli > spiky.bill().load_factor_milli);
    }

    #[test]
    fn gap_is_reported_not_integrated() {
        let mut m = DemandMeter::new(tariff(), 2_000_000, 600).unwrap();
        m.add_sample(0, 100_000).unwrap();
        m.add_sample(300, 100_000).unwrap();
        m.add_sample(300 + 7200, 100_000).unwrap(); // 2 h metering gap
        m.add_sample(300 + 7500, 100_000).unwrap();
        let b = m.bill();
        assert_eq!(b.gap_seconds, 7200);
        assert_eq!(b.metered_seconds, 600);
        // Only 600 s at 100 kW = 16.667 kWh.
        assert_eq!(b.total_milli_kwh, 16_667);
    }

    #[test]
    fn invalid_samples_rejected() {
        let mut m = meter();
        m.add_sample(100, 1000).unwrap();
        assert!(matches!(
            m.add_sample(100, 1000),
            Err(MeterError::NonMonotonic { .. })
        ));
        assert!(matches!(
            m.add_sample(200, -5),
            Err(MeterError::NegativePower { .. })
        ));
        assert!(matches!(
            m.add_sample(200, 3_000_000),
            Err(MeterError::PowerAboveCapacity { .. })
        ));
    }

    #[test]
    fn invalid_tariffs_rejected() {
        let mut t = tariff();
        t.windows[0].end_minute = 1000; // leaves a hole
        assert!(DemandMeter::new(t, 1000, 60).is_err());
        let mut t = tariff();
        t.windows[1].start_minute = 1000; // overlaps
        assert!(DemandMeter::new(t, 1000, 60).is_err());
    }

    #[test]
    fn register_rollover_delta() {
        assert_eq!(register_delta_milli_kwh(999_000, 1_500, 1_000_000), 2_500);
        assert_eq!(register_delta_milli_kwh(100, 250, 1_000_000), 150);
        assert_eq!(register_delta_milli_kwh(500, 500, 1_000_000), 0);
    }

    #[test]
    fn timezone_shifts_peak_window() {
        // UTC+5: 13:30 UTC = 18:30 local, inside the peak window.
        let mut t = tariff();
        t.tz_offset_secs = 5 * 3600;
        let mut m = DemandMeter::new(t, 2_000_000, 3600).unwrap();
        m.add_sample(13 * 3600 + 1800, 60_000).unwrap();
        m.add_sample(14 * 3600 + 1800, 60_000).unwrap();
        let b = m.bill();
        assert_eq!(b.energy_milli_kwh_by_window["peak"], 60_000);
        assert_eq!(b.energy_milli_kwh_by_window["offpeak"], 0);
    }
}
