# E-SYNTH-CONNECT-008 — floating control input

**Severity:** warning
**Stage:** erc — connectivity

## What this means

An `input` pin on an active part that is otherwise in use has no
connection at all. A floating CMOS input sits at an undefined level and
draws crowbar current; an unused gate input can oscillate and inject
noise, and an unconnected enable leaves a regulator off. Required pins
are handled by `E-SYNTH-CONNECT-001`, a wholly unconnected part by
`E-SYNTH-CONNECT-006`, and reset/boot pins by their own rules, so this
rule covers the middle case: a used part with a stray input.

## Minimal reproduction

```synth
board "x" {
  component U1: ic "lm555_timer"
  component C1: capacitor "c_generic_0603"
  connect U1.vcc -> C1.p1
  connect U1.gnd -> C1.p2
  // ctrl is the only non-required input, and it floats
}
```

## Scope

Only parts of kind `mcu`, `ic`, `logic`, `gate`, `opamp`, `comparator`,
`buffer`, `inverter`, `flip_flop`, `memory` and `regulator` are checked. A
floating enable on a `sensor`, `modem`, `relay`, `filter`, `transistor`,
`level_shifter`, `fpga` or `secure_element` part is not reported by this rule.

## Suggested fix

Tie the input to a rail (directly or through a resistor) or drive it.
A `no_connect` marker does not stop an input from floating: use it only
for an input the part's datasheet allows to be left open (an internal
pull-up or pull-down), and say so in a comment.

This rule is a warning, not an error, until the registry can record which
inputs a datasheet allows to float. Until then a `no_connect` is the only way
to silence it, and it silences it for every input, so review each one.

An input whose registry pin carries `internal_pull` (`"up"` or `"down"`, from
the part's datasheet) does not float and is not reported.
