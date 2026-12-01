# E-SYNTH-CONNECT-010 — dangling passive terminal

**Severity:** warning
**Stage:** erc — connectivity

## What this means

A two-terminal passive (resistor, capacitor, LED or diode) has one
terminal on a net and the other on nothing. The part sits in the BOM and
the layout but carries no current: the status LED whose anode reaches
nothing, or the divider resistor whose free end was meant to reach EN.

A part with neither terminal connected is `E-SYNTH-CONNECT-006`'s story.
An intentional spare is declared with `no_connect`, which silences this
rule.

## Minimal reproduction

```synth
board "x" {
  layers 2
  component D1: led "ltst_c190kgkt"
  component U1: ic "lm555_timer"
  connect D1.cathode -> U1.gnd
  // D1.anode is on no net, so the LED can never light
}
```

## Suggested fix

Wire the floating terminal to its net, or add `no_connect D1.anode` if
the part is deliberately unused.
