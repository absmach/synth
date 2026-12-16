# W-SYNTH-POWER-020 — estimated rail demand exceeds a part rating

**Severity:** warning
**Stage:** erc — power

## What this means

The calculated downstream rail demand exceeds a connector or discrete part's
current rating. This estimate is conservative: it can count a multi-rail load
at its full declared maximum on each supply rail and assumes every declared
load reaches its maximum at once. It is a review warning, not a release-blocking
proof of overload.

## Minimal reproduction

```synth
board "x" {
  component J1: connector "rated_500mA"
  component U1: mcu "rated_800mA"
  connect J1.vcc -> U1.vcc
}
```

## Suggested fix

Review the real load profile and the part's qualified rating. Reduce demand or
choose a higher-rated part if the overload is real; otherwise add authoritative
load data and retain the warning as engineering evidence.
