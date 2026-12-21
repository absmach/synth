# E-SYNTH-POWER-010 — rail load exceeds the regulator's current limit

**Severity:** error
**Stage:** erc — power

## What this means

The estimated known demand across a regulator's complete downstream power
tree exceeds its declared current limit after configured headroom. The
estimate follows series protection parts and child regulators, applies a
nominal 85% efficiency to switching converters when both rail voltages are
known, and reports only loads with declared current draws. A part supplied
from several rails counts once, at its declared maximum, on any rail that
feeds them all. An unrated output
regulator with known demand is reported separately as
[`W-SYNTH-POWER-021`](W-SYNTH-POWER-021.md).

## Minimal reproduction

```synth
board "x" {
  component U1: regulator "ams1117_3v3"   // 800mA
  component U2: mcu "atmega328p"          // 200mA each
  component U3: mcu "atmega328p"
  component U4: mcu "atmega328p"
  component U5: mcu "atmega328p"
  component U6: mcu "atmega328p"          // Total downstream known demand: 1000mA
  connect U1.vout -> U2.vcc
  connect U1.vout -> U3.vcc
  connect U1.vout -> U4.vcc
  connect U1.vout -> U5.vcc
  connect U1.vout -> U6.vcc
}
```

## Suggested fix

The estimate is deliberately a blocking check because it compares downstream
load capability against the regulator's qualified maximum. Split the rail,
choose a higher-current regulator, reduce the load, or provide better load
data. Require engineering headroom with
`power_budget_headroom_pct` (e.g. `20.0`) in `<design>.synth.erc.toml`.
