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

## Day 54: Modbus RTU Frame Codec (Rust)

[`day-54-modbus-rtu-codec/`](day-54-modbus-rtu-codec/) - A strict, dependency-free codec for the serial protocol factory equipment actually speaks: PLCs, energy meters, drives and sensor blocks on RS-485. It encodes and decodes function codes 0x03, 0x04, 0x06 and 0x10 plus exception responses, so a gateway or safety monitor can poll equipment without trusting a single unvalidated byte from a noisy line.

Research basis: Modbus RTU frames carry a 1-byte unit address (1 to 247, with 0 as broadcast for writes only, 248 to 255 reserved), a function code, big-endian data and a CRC-16/Modbus checksum sent low byte first, inside a hard 256-byte frame ceiling with no start or end markers. Register limits fall out of that ceiling: reads cap at 125 registers and write-multiple at 123, because the PDU may not exceed 253 bytes. A server that cannot honour a request replies with the function code plus 0x80 and a single exception code, while a bad CRC gets silence, which is why a timeout usually means wiring or baud rate, not a wrong register. Sources: https://serialdock.net/tools/modbus-rtu-decoder/ and https://parser-json.com/guides/en/modbus.html

Design: Requests and responses decode through separate entry points because 0x10 has different layouts per direction, so the codec never guesses. Every frame passes size, truncation and CRC checks before any field is trusted, and each failure is a distinct typed error, so callers can retry line noise (bad CRC, truncation) differently from programming errors (reserved address, illegal count, byte-count disagreement). Broadcast is accepted only on write requests and rejected in responses and reads, byte-count fields must match the payload exactly, and start plus quantity may not overflow the 16-bit register space. Register pairs convert to and from u32 and f32 in big-endian word order, the layout meters document for voltage, current and power values.

Tests: 21/21 passing, covering the published CRC check value (0x4B37 for "123456789"), known wire vectors for read, write-single and exception frames, round trips in both directions, broadcast rules, address and count limits at their exact boundaries, range overflow, bad CRC versus truncation as distinct errors, byte-count mismatch, unsupported functions, all nine exception codes, and the value helpers. `cargo clippy --all-targets -- -D warnings` is clean with pedantic lints enabled, and `cargo fmt` is applied.

```bash
cd day-54-modbus-rtu-codec
cargo test
cargo clippy --all-targets -- -D warnings
cargo run
```

![Day 54 actual test output](docs/screenshots/day-54-output.svg)

## Contributors

- **Mashhood Ali** ([@MASHHOOD2019](https://github.com/MASHHOOD2019)) - author and maintainer.

## License

MIT. See [LICENSE](LICENSE).
