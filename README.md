# Rust Systems Engineering - Days 51 to 55

Memory-safe Rust systems engineering for industrial reliability: fixed-point metering, telemetry, clippy-clean tested code.

## Day 52: Industrial Demand Meter (Rust)

[`day-52-demand-meter/`](day-52-demand-meter/) - a factory electricity
bill is not just kilowatt-hours. Utilities charge for the highest
average demand over a metering interval (typically 15 or 30 minutes)
and price energy by time of use, so one badly staggered machine start
can set the demand charge for the whole month while total consumption
looks normal.

Research basis: industrial tariffs combine volumetric energy charges,
peak demand charges on the highest interval average, time-of-use price
spreads and power-factor penalties; two plants with identical kWh can
receive very different invoices depending on load shape and load factor.
Sources: https://zhongmengelectric.com/why-is-my-electricity-bill-so-high/
and https://siliconwit.com/learn/electrical-power-machines/tariffs-demand-load-profiles/

Design: integer arithmetic only - power in watts, energy in doubled
watt-seconds so trapezoidal integration never rounds, money in minor
units rounded half-up once at the end. Sample intervals are split at
tariff-window and 15-minute demand-block boundaries with exact linear
interpolation, so energy is never billed in the wrong window. Metering
gaps are reported as gap seconds, never integrated across. Tariffs are
validated to cover the full day exactly once; timezone offset is
explicit. The bill reports energy per window, peak block demand,
average demand, load factor, and energy/demand costs separately. A
register-rollover helper handles cumulative meter readings wrapping.

Tests: 10/10 cargo tests pass, `cargo clippy --all-targets -- -D warnings`
clean. The demo binary meters a synthetic factory day and prints the bill.

```bash
cd day-52-demand-meter
cargo test
cargo run
```

![Day 52 actual test output](docs/screenshots/day-52-output.svg)

## Contributors

- **Mashhood Ali** ([@MASHHOOD2019](https://github.com/MASHHOOD2019)) - author and maintainer.

## License

MIT. See [LICENSE](LICENSE).
