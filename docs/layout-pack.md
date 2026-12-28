# Layout pack: placing and routing a board outside Synth

Synth can hand a compiled design to someone else to place and route: a
person, or a language model. It gives them a pack of exact facts, builds the
KiCad board from the two small files they write, and judges the result. The
pack is designed so a model has nothing to guess:

- **Closed.** It lists every part, pad and net, and says so. Nothing else
  may appear in the layout, and `build-board` refuses anything that does.
- **Precomputed.** Numbers carry their unit in the field name
  (`max_distance_mm`, `min_clearance_mm`) and come from the same functions
  the checks use: capacitor limits from the support-distance check, track
  widths and clearances from the table the export writes for KiCad, fab
  minimums from the manufacturer profile, rule text from `docs/diagnostics`.
- **Explicit about gaps.** A fact Synth does not have is written as `null`,
  with a note where it matters, never left out.
- **One source for rules.** Every `must` in the pack is a rule
  `synth drc DESIGN --board BOARD` enforces; every `should` is a warning it
  reports. The instruction and the check cannot drift apart.

## Commands

```
synth brief DESIGN.synth --out pack/
synth facts DESIGN.synth part U1 | net VBUS | rule E-SYNTH-DRC-031
synth build-board DESIGN.synth --placement placement.toml [--copper copper.toml] --out board.kicad_pcb
synth drc DESIGN.synth --board board.kicad_pcb
synth route DESIGN.synth --placement placement.toml --copper-out copper.toml
synth copper --layout-pack board.kicad_pcb > copper.toml
```

`synth route --placement` routes the author's placement inside the author's
outline, and `--copper-out` writes what it drew as a `copper.toml`. With no
`--router` it routes with FastRoute, and with FreeRouting only when FastRoute
does not finish the board; `--router` names one engine and `--best-of` runs
them all. On a model's placement of env_logger FastRoute routed the board in
10 s with 8 vias, FreeRouting in 16 s with 12, and KiCadRoutingTools took 95 s,
laid 26 vias and put some in the USB-C connector's pads. The author then fixes only what the router
left (unrouted nets, findings, local improvements) by editing that file, and
`build-board` rebuilds the same board from the two files. Placement is where
judgement matters, and routing many nets at exact clearances is a search
problem, so this split plays each to its strength.

`synth copper --layout-pack` extracts an existing routed KiCad board into
`copper.toml`, including via layer spans, so a blind or buried via remains
blind or buried when `build-board` rebuilds the checkpoint.

`brief` exits 1 when a footprint library was not found on this machine: the
pack is still written, and `parts.json` marks those parts with
`footprint_found: false`, because their pads would be Synth's stand-ins.

## The pack

| File | Contents |
|---|---|
| `LAYOUT.md` | What the board is, the coordinate rules, the order of work, how each stage is checked, every rule by code |
| `board.json` | Copper layers, the outline limit, whether the bottom side may hold parts, fab minimums, stackup, the `.kicad_dru` rules |
| `parts.json` | Every part: footprint, courtyard, body, pads (offset, size, copper, net, pin name), pin 1, roles, edge and antenna needs, the author's placement wish |
| `placement.json` | Capacitors bound to chip pins with their maximum pad-to-pad distance; companions (ESD, pull-ups, reset parts); keep-outs; groups |
| `nets.json` | Every net with its pads and pin names, class, ground and return-path needs; the classes as KiCad checks them; diff pairs |
| `rules.json` | The checks with no code, and every rule code with `must` or `should`, its stage and summary |
| `schema/` | A JSON Schema for each file above and for `placement.toml` and `copper.toml` |

## Coordinates

KiCad board coordinates: millimetres, x to the right, y down, seen from the
top. A part's position is its footprint origin; pad offsets in `parts.json`
are relative to it with the part unrotated on the top side. Rotation is 0, 90,
180 or 270 degrees, counter-clockwise as seen from the top.

Exact pad positions are not left to arithmetic: `build-board` writes
`pads.json` next to the board, with every pad's board position, size, angle,
layers and net, read back from the board it built.

## What the layout author writes

`placement.toml`:

```toml
version = 1
outline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]   # closed polygon

[[part]]
ref = "U1"
x_mm = 12.5          # footprint origin
y_mm = 8.0
rotation_deg = 90    # 0, 90, 180 or 270
side = "top"         # or "bottom"
```

`copper.toml`:

```toml
version = 1

[[track]]
net = "VBUS"
layer = "F.Cu"
width_mm = 0.25
points_mm = [[10, 5], [14, 5], [14, 9]]   # straight segments

[[via]]
net = "VBUS"
at_mm = [14, 9]
drill_mm = 0.3
diameter_mm = 0.6
# Optional: defaults to the through-board span ["F.Cu", "B.Cu"].
layers = ["F.Cu", "In1.Cu"]   # blind via; inner-to-inner is buried

[[zone]]                                  # filled by KiCad when checked
net = "GND"
layer = "B.Cu"
outline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]
clearance_mm = 0.2                        # give it: left out, KiCad's 0.5 mm
priority = 0                              # optional
pad_connection = "solid"                  # solid, relief (default), tht_only, none
```

A pour's `clearance_mm` and `pad_connection` decide whether it reaches the
pads on its own net. Left out, KiCad pours with its own 0.5 mm gap and
thermal spokes, which miss 0.5 mm-pitch pads; the ground pads then read as
unconnected. `synth route --copper-out` writes both as the router set them.

Both files are refused, with every reason listed and nothing written, for:

- an unknown field;
- a part that is not in the design, a part left out, or a part placed twice;
- a rotation that is not a quarter turn;
- an unknown net, or a layer that is not a copper layer of the board;
- a track with fewer than two points, a width that is not positive, or a via
  whose drill is not smaller than its diameter;
- a polygon with fewer than three points or no area.

## How the board is built

`build-board` exports the design with Synth's own footprints at exactly the
given positions, the same export `synth drc --board` judges against. The
placer is not run: it would legalise the positions, seat connectors on edges
and pull support parts in, and the board would not be the one the author
placed. Overlaps, edges and distances are left to the finished-board checks. It then
replaces the exporter's outline, pours and copper with the author's outline,
tracks, vias and zones. The author never writes KiCad's format, so a
footprint cannot be redrawn and the file always loads.

## Order of work

`LAYOUT.md` in each pack states it with the design's own names:

1. Outline, then the parts that must be on an edge and any antenna.
2. The chips, with room for their bound capacitors and for escaping
   fine-pitch pins.
3. The bound capacitors within their distances, then the companions.
4. `build-board` and `drc --board`: fix every placement finding before
   routing.
5. Route: `synth route --placement --copper-out`, then fix what the router
   left; or draw the copper by hand, ground and power first, then nets with
   class rules, then the rest.
6. `build-board --copper` and `drc --board` until it exits 0.

See [finished-boards.md](finished-boards.md) for what `drc --board` checks and
what a clean result does not prove.
