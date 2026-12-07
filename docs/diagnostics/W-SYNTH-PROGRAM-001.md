# W-SYNTH-PROGRAM-001 — no way to load firmware into this part

**Severity:** warning
**Stage:** erc

## What this means

A part that runs firmware has no path to the outside for loading it. The
part's registry entry lists the ways a blank one can be programmed:

```toml
[[programming]]
method = "SWD"
pins = ["pa13", "pa14"]

[[programming]]
method = "UART bootloader"
pins = ["pa9", "pa10"]
straps = ["boot0"]
```

At least one method must have all of its `pins` on a connector or a test
point, directly, through series resistors, or through a USB-to-serial bridge.
A `strap` only has to be held at a level while the part starts, so a button or
a transistor is enough. A strap tied to a rail through a resistor alone cannot
be changed and does not count.

A part with no `[[programming]]` entry is not judged.

## Minimal reproduction

```synth
board "x" {
  component U1: mcu "stm32f103c8"   // pa13 and pa14 go nowhere
}
```

## Suggested fix

Bring the pins of one method out to a header or test points, with supply and
ground beside them:

```synth
component J1: connector "header_1x4"
connect U1.vdd  -> J1.p1
connect U1.pa13 -> J1.p2   // SWDIO
connect U1.pa14 -> J1.p3   // SWCLK
connect U1.vss  -> J1.p4
```

If the part is fitted already programmed, say so:

```synth
waive "W-SYNTH-PROGRAM-001" "U1" "programmed before assembly"
```
