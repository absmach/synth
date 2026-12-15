# Assembly

`synth assembly <board.kicad_pcb> [--placement FILE] [--corrections FILE]`
reads a board the way an assembly house does and prints each part and every
finding as JSON. It exits with the validation error code when there is a
finding.

It reads the `.kicad_pcb` the fab gets, so it judges any board, routed by
Synth or by hand.

## Which way round

A part can be put down the wrong way round when its pads look the same after
a quarter or half turn. That is a problem only when such a turn puts a
different pin on a pad:

- every part with more than two pins (an IC, a connector);
- a two-pad part that only works one way round: a diode, an LED, a polarised
  capacitor, a battery or a buzzer. These are known by KiCad's library names
  (`LED_SMD:`, `Diode_SMD:`, `CP_…`), by reference (`D`, `LED`, `BT`) or by
  pad names (`A`/`K`, `+`/`-`).

Pads numbered the same (a switch's two legs on one contact) are the same pin.

Each part gets an `orientation`:

| value | meaning |
|---|---|
| `any` | every way round is the same part: a resistor, a ceramic capacitor |
| `fixed` | the pads only fit one way |
| `marked` | the pads fit more than one way, and something shows which is right |
| `unmarked` | the pads fit more than one way, and nothing shows which is right: `E-SYNTH-ASSY-001` |

Two things can show the way:

- **The silkscreen.** The check turns the silk on the part's own side by each
  wrong turn. If it no longer lands on itself, within 0.2 mm, it shows the
  way. Silk within 0.05 mm of a pad's copper (plus the pad's mask margin) is
  left out, because the fab clears it.
- **A pad of another shape**, such as a square pin 1 among round ones.

Text is not read. A reference designator says nothing about pin 1.

## The placement file

Given `--placement`, every row is checked against the board. The file can be
KiCad's position file, JLCPCB's CPL, or any CSV whose header names a
designator, an x, a y, a rotation and a side, in any order. Values may carry
`mm`.

- **`E-SYNTH-ASSY-003`:** the row names a part that is not on the board.
- **`E-SYNTH-ASSY-002`:** the row disagrees with the board, in one of three
  ways:
  - **side:** the row's layer is not the part's side;
  - **angle:** the row's rotation, less any reviewed correction, is not the
    footprint's angle as the board file writes it. KiCad's position export
    writes the same angle, a bottom part's included. A turn that lands each
    pad on a pad of the same pin is harmless and is not reported: a resistor
    turned half way is the same resistor;
  - **place:** the row is more than 0.25 mm from the part. A position file
    may name the footprint's origin or the middle of its pads, so the nearer
    of the two counts. Synth's own `pnp.csv` and JLCPCB CPL name the footprint
    origin in the Gerber frame: y up, as `kicad-cli pcb export pos` writes it,
    because the row is laid over the fabrication artwork. A third-party file
    may point y down and put its origin anywhere; the check fits both from the
    rows: the y direction with the smaller total distance, and the median
    offset.

A part the machine should place but the file leaves out is listed in
`unplaced`. It may be hand soldered on purpose. A footprint marked do-not-populate,
`exclude_from_pos_files` or `board_only` is not expected in the file.

`--corrections` takes the reviewed rules `export-kicad --corrections` applies
(by LCSC part number, else by footprint), so a placement file written with
them still agrees.

## For a preview

Each part carries, in board millimetres with y down:

- `at` and `angle`: the footprint as the board file writes it;
- `center` and `size`: the middle and box of its pads, in its own frame;
- `pin1`: where pad 1 is;
- `placed`: where the placement file's row puts it, how far that is from the
  part (`off`), how far it turns it (`turned`), and where it puts pin 1.

A preview can draw each part where the machine will put it, with pin 1, beside
where the board wants it.
