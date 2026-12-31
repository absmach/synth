# Manufacturing limits

Every board is held to a set of manufacturing limits: the narrowest track, the smallest gap, the smallest via and hole. The exported KiCad project and rule file carry them, the router works to them, and Synth's own checks judge the board against them. This page says where they come from.

## Where the limits come from

In this order:

1. **A manufacturer the board names.** `manufacturer "…"` always wins. The name is looked up first among the manufacturers the source defines, then among the built-in profiles (`jlc-standard`, `jlc-filled-via`, `jlc-advanced`, `jlc-hdi`, `pcbway`, `oshpark`).
2. **Limits the board states for itself.** With no manufacturer named, a `limits` block holds, whether its figures are stricter or looser than the default profile's. A board imported from KiCad is in this case: it names no manufacturer and keeps the limits of its own project.
3. **The default profile.** A board that names no manufacturer and states no limits takes `jlc-standard`. It is a default, never imposed over limits the design states.

One function decides this for every consumer (`ManufacturerProfile::resolve_for_board`), so the exported rules, the router and the checks cannot disagree.

## Stating limits in the board

```synth
board "carrier" {
  layers 12
  limits {
    min_trace_width 0.1mm
    min_clearance 0.125mm
    min_via_diameter 0.4mm
    min_drill 0.2mm
    min_annular_ring 0.1mm
  }
}
```

A board has one `limits` block at most (`E-SYNTH-BOARD-015`).

| Limit | Meaning | KiCad design rule |
| --- | --- | --- |
| `min_trace_width` | Narrowest track. | `min_track_width` |
| `min_clearance` | Smallest gap between copper of two nets. | `min_clearance` |
| `min_via_diameter` | Smallest via, across its copper. | `min_via_diameter` |
| `min_drill` | Smallest drilled hole, of a via or of a part. | `min_through_hole_diameter` |
| `min_annular_ring` | Narrowest ring of copper round a via's hole. | `min_via_annular_width` |
| `min_pth_annular_ring` | Narrowest ring round the plated hole of a part's lead. | a rule in the `.kicad_dru`, where it is wider than a via's |
| `min_hole_clearance` | Smallest gap from a hole's edge to copper of another net. | `min_hole_clearance` and the `.kicad_dru` |
| `min_edge_clearance` | Smallest gap from copper to the board edge. | `min_copper_edge_clearance` and the `.kicad_dru` |

Every limit is optional and takes a length (`0.4mm`, `16mil`). One that is left out is the default profile's. So is every figure the language has no limit for, such as the silkscreen and solder-mask figures and whether the process fills a via in a pad. An unknown name is `E-SYNTH-PARSE-012`, a name written twice is `E-SYNTH-PARSE-046`, a missing value is `E-SYNTH-PARSE-026`, a unit that is not a length is a unit error, and a limit of zero is `E-SYNTH-BOARD-017`.

A smallest via is a hole and the ring round it. Where the limits state `min_via_diameter` and no `min_annular_ring`, the ring is what that via leaves round the smallest hole, when that is narrower than the default: a 0.4 mm via over a 0.2 mm hole states a 0.1 mm ring. Where all three are stated and disagree, the hole and the ring hold, as they do in KiCad, which checks each on its own.

## Defining a manufacturer

The same limits can be given a name. A `manufacturer` statement with a body defines a manufacturer and selects nothing; the plain statement selects it.

```synth
board "carrier" {
  layers 12
  manufacturer "MyFab" {
    min_via_diameter 0.4mm
    min_drill 0.2mm
    min_annular_ring 0.1mm
  }
  manufacturer "MyFab"
}
```

An inline `limits` block is the same thing without a name: both replace the default profile's figures with the ones stated and keep the rest.

Names compare without regard to case. Two definitions of one name are an error (`E-SYNTH-BOARD-016`). A definition may not take the name of a built-in profile (`E-SYNTH-PROCESS-007`); nothing is shadowed in silence.

## Keeping definitions in their own file

A definition usually lives in a file of its own, which each design imports. An imported file's statements become the importing board's, so a definition is in scope wherever the file is imported, directly or through another file.

`fabs.synth`:

```synth
board "fabs" {
  manufacturer "MyFab" {
    min_via_diameter 0.4mm
    min_drill 0.2mm
    min_annular_ring 0.1mm
  }
}
```

`carrier.synth`:

```synth
import "fabs.synth"

board "carrier" {
  layers 12
  manufacturer "MyFab"
}
```

A file is read once however many imports reach it, so two files that both import `fabs.synth` do not make its definitions duplicates.

## Limits inside an area

A board can state limits that hold only in one place. The usual case is the ground under a fine-pitch ball grid, where the fabricator drills a smaller hole and holds a smaller gap than on the rest of the board, and the tracks cannot leave the pads without them.

```synth
board "carrier" {
  layers 12
  limits {
    min_clearance 0.125mm
    min_drill 0.3mm
  }
  area "underFPGA" {
    polygon (138.7mm, 206.3mm) (163.5mm, 206.3mm) (163.5mm, 230.5mm) (138.7mm, 230.5mm)
    layers "F.Cu", "In2.Cu"
    limits {
      min_clearance 0.1mm
      min_drill 0.2mm
      min_via_diameter 0.4mm
    }
  }
}
```

- **`polygon`** is the outline, three vertices or more, in board millimetres: the frame of the part placements and of a keepout's `at`.
- **`layers`** are the copper layers the area covers. Left out, it covers all of them.
- **`limits`** are the limits that hold inside. An area may state `min_trace_width`, `min_clearance`, `min_via_diameter`, `min_drill` and `min_annular_ring`; the ring of a part's hole, the gap to a hole and the gap to the board edge are the board's alone (`E-SYNTH-PARSE-012`). An area with no `limits` is only a named place.

Inside the area each limit it states replaces the board's, looser or stricter; a limit it does not state is the board's. Copper is in the area when any part of it is: a via whose ring reaches over the edge, a track with one end inside. For a gap between two pieces of copper, either one being in the area is enough. Where two areas overlap and both state a limit, the later one in the source holds. These are the rules KiCad applies to the exported board, so Synth's checks and KiCad's agree.

Each area has its own name (`E-SYNTH-BOARD-018`). Two places that share limits are two areas, each stating them. A malformed block is `E-SYNTH-PARSE-057`; a layer the board does not have, or a polygon that encloses nothing, is `E-SYNTH-AREA-001`.

**A named manufacturer is never undercut.** On a board that names a manufacturer, an area limit looser than the manufacturer's is an error (`E-SYNTH-AREA-002`). On a board held to its own `limits`, or to the default profile, the area is the owner's statement and stands.

### In the exported project

Each area is written to the `.kicad_pcb` as a rule area of the same name that forbids nothing, on its layers. Limits are written as scope-specific rules in the `.kicad_dru`:

```
(rule "underFPGA clearance"
  (constraint clearance (min 0.1mm))
  (condition "A.intersectsArea('underFPGA') || B.intersectsArea('underFPGA')"))
(rule "underFPGA via limits"
  (constraint hole_size (min 0.2mm))
  (constraint via_diameter (min 0.4mm))
  (condition "A.Type == 'Via' && A.intersectsArea('underFPGA')"))
```

| Area limit | Constraint |
| --- | --- |
| `min_clearance` | `clearance` |
| `min_drill` (vias) | `hole_size` |
| `min_via_diameter` | `via_diameter` |
| `min_trace_width` | `track_width` |
| `min_annular_ring` (vias) | `annular_width` |

The board-wide rules in the `.kicad_pro` stay the board's own. KiCad takes the last rule that matches, and a custom rule over a board-wide minimum: with `min_through_hole_diameter` 0.3 mm in the project, KiCad 10 accepts a 0.4 mm via over a 0.2 mm hole inside the area and refuses the same via outside it, and likewise a 0.11 mm gap under a 0.125 mm `min_clearance`. The router reads the same two files. Since KiCad's `hole_size` and `annular_width` also constrain plated through-hole pads, the area rules restrict them to vias, matching Synth's area-limit model; through-hole pad drilling and annular width remain governed by the board limits.

The area's rule comes after the board's own rules and before the rules that are narrower than a place: a filled via in a pad, the spacing a net's voltage needs, a net class's length. Those still win inside the area. Synth's own fan-out rule, which lets the grid of a fine-pitch package be escaped at the fabricator's minimum clearance, is not written for a package under an area that states a clearance: there the area's figure holds, looser or stricter.

`synth import kicad` reads named rule areas and the rules on them back into `area` blocks; see [KiCad workflows](kicad-workflows.md).

## A manufacturer and limits together

A board that names a manufacturer and also has a `limits` block is held to the manufacturer's limits. `W-SYNTH-PROCESS-002` reports it and names each stated limit that is looser than the manufacturer's. Synth never accepts a limit looser than a named manufacturer's.

## Copper that is already under a limit

A board can carry copper under a limit it states itself; an imported board often does (`W-SYNTH-KICAD-110`). The owner settles it one of two ways:

- change the limit to the size the board uses, which then holds for new copper too; or
- keep the limit and accept the copper that is there with an `override`, down to a size:

```synth
limits { min_drill 0.3mm }
override "drill_out_of_range" "min_drill 0.2mm" "the fan-out under U1 was built with 0.2 mm vias"
```

The findings that can be named are `track_width` (`min_trace_width`), `via_diameter` (`min_via_diameter`), `drill_out_of_range` (`min_drill`) and `annular_width` (`min_annular_ring`). Smaller copper still blocks. This works only against a limit of the board's own `limits` block: a named manufacturer's limit, built-in or defined in source, and the default profile's are what can be built and are never overridden (`E-SYNTH-OVERRIDE-001`). The owner writes the override; no tool adds one.

## `limits` and `minimum`

`limits` says what can be made. `minimum` says what the design allows, on top of that: the stricter of a `minimum` figure and the limit holds, whichever of the three sources the limit came from. Use `minimum` to ask for a larger via than the manufacturer's smallest; use `limits` or a definition to say what the manufacturer's smallest is.

## Which limits a run used

Synth says where the limits came from wherever it reports them:

- `synth validate` ends with a `limits: checked against …` line, and its JSON output has a `limits` object with the profile, the source and a summary.
- The name of the profile in DRC and routing reports reads `design limits over jlc-standard` or `MyFab over jlc-standard` when the limits are stated in source. The second half names the profile that every unstated figure comes from.
- The layout pack's `fab.limits_source` and the evidence file `fabrication.json` (`limits_source`) carry the same.

The source is one of: the named manufacturer (built-in), the named manufacturer defined in the design, the design's own limits, or the default profile. For limits stated in source it lists the limits left out, which come from the default profile.

## Boards imported from KiCad

`synth import kicad` writes the design rules of the board's `.kicad_pro` as a `limits` block, exactly as stated, and names no manufacturer. Where the board's own copper breaks one, it says so and leaves the choice to the owner. See [KiCad workflows](kicad-workflows.md#copper-kept-dropped-and-validated).
