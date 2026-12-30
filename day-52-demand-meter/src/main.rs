use day_52_demand_meter::{DemandMeter, Tariff, TariffWindow};

fn main() {
    let tariff = Tariff {
        windows: vec![
            TariffWindow {
                name: "offpeak".into(),
                start_minute: 0,
                end_minute: 1080,
                rate_minor_per_kwh: 2000,
            },
            TariffWindow {
                name: "peak".into(),
                start_minute: 1080,
                end_minute: 1440,
                rate_minor_per_kwh: 4000,
            },
        ],
        demand_rate_minor_per_kw: 50_000,
        tz_offset_secs: 5 * 3600, // PKT
    };
    let mut meter = DemandMeter::new(tariff, 2_000_000, 3600).expect("valid tariff");

    // One factory day, 5-minute samples: night base load, morning ramp,
    // a simultaneous-start spike at 08:00, evening peak-window running.
    let day_start = 0; // local midnight in epoch terms for the demo
    for step in 0..=288 {
        let minute = step * 5;
        let kw = match minute {
            0..=360 => 80,
            361..=480 => 80 + (minute - 360) * 2,
            481..=495 => 720, // everything started at once
            496..=1080 => 420,
            1081..=1320 => 350,
            _ => 90,
        };
        meter
            .add_sample(day_start + minute * 60 - 5 * 3600, kw * 1000)
            .expect("monotonic samples");
    }

    let bill = meter.bill();
    println!("energy by window (kWh):");
    for (window, milli) in &bill.energy_milli_kwh_by_window {
        println!("  {window}: {}.{:03}", milli / 1000, milli % 1000);
    }
    println!(
        "total: {}.{:03} kWh",
        bill.total_milli_kwh / 1000,
        bill.total_milli_kwh % 1000
    );
    println!(
        "peak 15-min demand: {}.{:03} kW",
        bill.peak_demand_milli_kw / 1000,
        bill.peak_demand_milli_kw % 1000
    );
    println!(
        "average demand: {}.{:03} kW, load factor: {}.{:03}",
        bill.average_demand_milli_kw / 1000,
        bill.average_demand_milli_kw % 1000,
        bill.load_factor_milli / 1000,
        bill.load_factor_milli % 1000
    );
    println!("energy cost (minor units): {}", bill.energy_cost_minor);
    println!("demand cost (minor units): {}", bill.demand_cost_minor);
    println!("gap seconds: {}", bill.gap_seconds);
}
