# E-SYNTH-CONNECT-010 — dangling passive terminal

**Severity:** warning
**Stage:** erc — connectivity

## What this means

A two-terminal part (resistor, capacitor, LED, diode, inductor or ferrite
bead, fuse or crystal) has one
terminal on a net and the other on nothing. The part is in the schematic
and the layout but carries no current: the status LED whose anode reaches
nothing, or the divider resistor whose free end was meant to reach EN.

A part with neither terminal connected is `E-SYNTH-CONNECT-006`'s story.
A component marked do-not-populate is skipped: a footprint option with one end
wired is a legitimate tuning pattern.
Declaring the spare terminal `no_connect` does not silence this rule: the
part still carries no current, so wire the terminal or remove the part. A `no_connect` is not a waiver here; a part that is deliberately unused should be removed, or the warning waived in the design (waivers are applied to the diagnostics a design produces).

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

Wire the floating terminal, or remove the part if it is genuinely unused.
