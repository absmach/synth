# E-SYNTH-ASSY-002 — the placement file disagrees with the board

**Severity:** error
**Stage:** assembly (`synth assembly --placement`)

## What this means

The placement file is what the assembler's machine follows, and one of its
rows disagrees with the board in one of three ways:

- **side:** it puts the part on the other side;
- **angle:** its rotation, less any reviewed correction, turns the part from
  the board's angle in a way that puts pins on the wrong pads. A turn that
  lands each pad on a pad of the same pin, such as a resistor turned half
  way, is not reported;
- **place:** it puts the part more than 0.25 mm from its pads, after fitting
  the file's own origin and y direction.

The board's angle is the one the board file writes, which is also what
KiCad's position export writes, a bottom part's included.

## Minimal reproduction

```
synth export-kicad board.synth --out out --pnp
# edit out/pnp.csv: set a part's Layer to the other side
synth assembly out/board.kicad_pcb --placement out/pnp.csv
```

## Suggested fix

Write the placement file from the board you send, not from an earlier copy
of the positions. If the assembler asks for a rotation correction for a
package, give it to both the writer and this check with `--corrections`. See
[assembly](../assembly.md).
