# E-SYNTH-RF-003 — RF net missing trace impedance constraint

**Severity:** warning
**Stage:** erc — rf

## What this means

A pin with the `rf_feed` capability sits on a net that has no controlled
impedance target. RF routing needs a controlled impedance to avoid reflections
and mismatch loss.

The check accepts either:

- the net's netclass declares `impedance` (the usual case: a single-ended
  50 ohm feed), or
- the net is a leg of a `diff_pair` that declares `impedance` (a differential
  feed).

## Minimal reproduction

```synth
board "rf_imp_test" {
  layers 2
  component U1: antenna "ant_chip_2g4"
  component U2: mcu "nrf52840"

  connect U1.feed -> U2.ant
}
```

## Suggested fix

Put the feed net in a netclass with a 50 ohm target. With a `stackup`, the
exporter derives the track width from it:

```synth
netclass "RF50" { impedance 50ohm }
net "ANT_FEED" class "RF50" { U1.feed U2.ant }
```

Do not declare a `diff_pair` naming two pins of the same net to satisfy this
check; use a `diff_pair` only for a real differential feed.
