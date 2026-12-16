# W-SYNTH-POWER-021 — regulator current capability is unknown

**Severity:** warning
**Stage:** erc — power

## What this means

A regulator with a recognized output rail has known downstream demand but no
declared maximum output current. The load cannot be verified against a
regulator capability until its rating is qualified.

## Minimal reproduction

```synth
board "x" {
  component U1: regulator "unrated_regulator"
  component U2: mcu "rated_100mA"
  connect U1.vout -> U2.vcc
}
```

## Suggested fix

Add a datasheet-backed `operating_conditions.max_current_ma` to the regulator
manifest, or select a regulator with a qualified current rating.
