# Judging a finished board

`synth drc <design.synth> --board <board.kicad_pcb>` judges a board that was
placed and routed outside Synth, by a model writing KiCad files or by a
person in KiCad. No router runs. The board faces the checks a board Synth
routed faces, and Synth's placement rules on top.

```sh
synth drc gateway.synth --board gateway.kicad_pcb --pretty > verdict.json
```

The exit code is 0 only when nothing blocks. The JSON is the routing run
record (`state`, `validation`) with `signal_integrity`, `placement`,
`placement_diagnostics`, `off_quarter_turn` and an overall `drc_clean`.

## What the board is judged against

Synth exports its own un-routed board of the design, the baseline. Its parts
are put where the finished board has them, through an imported placement
sidecar the placer keeps exactly, so the export never depends on Synth's
placer finding a layout of its own, and the design's declared outline is not
applied to it. The finished board then takes the routed board's place beside
that export's project and design-rule files, so KiCad's DRC runs with the
design's net classes and clearances.

## The checks

| Check | What it catches | Where |
|---|---|---|
| Topology against the baseline | a part dropped or added, a net lost, a pad moved to another net, a copper layer lost | `synth_router::validate::compare_topology` |
| Footprint identity | a footprint swapped for another, a pad moved, resized, reshaped, turned or added, a part mirrored on the same side, a part moved to the other side without being mirrored | `synth_router::footprint_identity` |
| Connectivity | every net's pads joined by copper, rebuilt from tracks, vias and filled zones, never from a tool's report | `synth_router::validate::check_connectivity` |
| KiCad DRC | clearances, widths, drills, courtyards, edge clearance, with zones refilled | `kicad-cli pcb drc` |
| Signal integrity | impedance, crosstalk, differential skew, ampacity, return paths, IR drop, voltage clearance, plane splits, thermal reliefs | `synth_drc::check_signal_integrity` and the rules beside it |
| Placement | courtyards apart (`E-SYNTH-DRC-008`), connectors facing out of their edge (`-011`) at the right depth (`-024`), parts reached from outside on an edge (`-031`), module antennas at the edge (`-032`), EMC placement rules, design keep-outs (`E-SYNTH-PLACE-004`), decoupling distance (`W-SYNTH-PLACE-003`), parts on the bottom of a single-sided design (`E-SYNTH-PLACE-009`), the board within its declared outline (`E-SYNTH-BOARD-006`) | `synth_drc::finished` |

## Reading the placement back

Synth's placement rules read a part's side and quarter turn. A finished
board's footprint stores an angle, but what it means for a bottom-side part
depends on how the part was flipped: KiCad flips left-right or top-bottom
depending on a setting, and a model writing the file may do either. So the
angle is not used. For each part, the rigid motion that carries Synth's own
footprint onto the finished one is fitted from the pads, and the side and turn
are read from that motion. A part is where its pads are, whatever wrote the
file. The fixtures in `crates/synth-router/tests/fixtures/footprint_identity`
were made with KiCad 10, with both flip directions; the tests rebuild every
pad from the read-back side and turn and require it to land on KiCad's.

A part turned by an angle that is not a quarter turn is listed in
`off_quarter_turn` and left out of the placement rules that read orientation.
For a part that must face an edge (`edge_mount`, `antenna_face`) that is
itself an error. Courtyard overlap for such a part is still KiCad DRC's.

## What a clean result does not prove

- **The circuit is right.** The baseline is Synth's export of the design, so a
  wrong circuit or a wrong pin map in the part library is wrong on every
  board, routed by Synth or not. Those are the compiler's checks, run before
  any board exists.
- **The layout is good.** The checks find rule violations. Whether the
  placement is sensible for the product (compact, grouped, readable, what the
  brief asked for) is a judgement no rule here makes.
- **A part outside these rules is right.** Only parts whose registry entry
  declares `mating_face`, `edge_mount` or `antenna_face` are judged for edge
  placement. A part missing those facts is not checked for them.
