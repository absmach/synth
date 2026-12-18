# W-SYNTH-DRC-041 — converter ground pin misses the exposed pad

**Severity:** warning
**Stage:** drc — routed board

## What this means

A switching converter has a ground pin and a ground exposed pad, and no copper
on the converter's own layer joins them. The two are connected, through vias and
a plane, so nothing is open.

The pin carries the current the converter switches. Going down to a plane and up
again adds the inductance of the vias to the loop that the input capacitor is
placed close for, and that inductance shows up as ringing on the switching node.

A track or a filled area counts. The check needs a pad at least four times the
area of the pin, so a converter with no exposed pad is not judged.

## Minimal reproduction

A 12 V copper area is drawn over a converter's input pins. It leaves the ground
pin beside them on an island with one via.

## Suggested fix

Join the pin to the exposed pad with a short, wide track under the chip, and lay
it before the signals. See [W-SYNTH-DRC-040](W-SYNTH-DRC-040.md) for what usually
takes that space.
