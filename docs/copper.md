# The copper as a circuit (`synth copper`)

A schematic joins every pin of a net at one point. A board does not: a
decoupling capacitor 30 mm from its chip has 30 mm of track between them, with
that track's resistance and inductance. `synth copper` reads a routed
`.kicad_pcb` and prints its copper as the circuit it adds, so a simulation can
put each part on its own pad.

```sh
synth copper board.kicad_pcb --pretty
```

It reads the file only; it does not refill zones. Run it on a board KiCad has
refilled (`kicad-cli` DRC refills it) so that each pour is the copper that was
actually poured.

## What it gives

| Field | What it is |
|---|---|
| `layers` | Copper layers, top first. |
| `nodes` | Each node's net, layer and position (mm). |
| `pads` | The node of each pad, by `REF.PAD`. |
| `pieces` | The copper between two nodes: `kind` (`track`, `via` or `spoke`), `net`, `layer`, nodes `a` and `b`, `length_mm`, `width_mm` (a via's drill), `ohms`, `henries`, and `rated_amps`: the current that warms a track or via by 10 °C (IPC-2221; `k` 0.048 on an outer layer and for a via barrel, 0.024 inside). A simulation that knows the current through each piece can tell how warm it gets. |
| `unfollowed` | Nets whose copper does not join all their pads, with the pads of each separate piece of copper. |
| `assumptions` | What the circuit leaves out, to report beside any result built on it. |

## How each piece is reckoned

- **Track:** R = ρL / (w·t), with ρ = 1.72e-8 Ω·m (copper at 20 °C) and t the
  layer's copper thickness. L = 0.2 nH/mm × L × ln(5.98h / (0.8w + t)) (IPC-2141
  microstrip), with h the distance to the nearest other copper layer, where the
  track's current returns. The logarithm is held at 0.1 or more.
- **Via:** a plated barrel 25 µm thick between consecutive copper layers.
  R = ρh / (π(d + p)p), L = 0.2 nH/mm × h × (ln(4h/d) + 1).
- **Pour:** each piece KiCad poured (`filled_polygon`) is one node. A pad it
  reaches joins it through 0.5 mΩ of spokes; tracks and vias that end in it
  join it directly. A pad with `zone_connect 0` is not joined. A zone with no
  fill in the file is read by its outline.
- **Junctions:** a track that ends on the middle of another, or that crosses a
  pad or via of its net, is cut there. Track ends whose round copper overlaps
  are joined, as is a track end that touches a pad's real outline or a via.

Thickness and spacing come from the board's `(stackup …)`. A board with none
is read as 35 µm copper on a 1.6 mm board, its layers evenly spaced, and the
assumptions say so.

## What it leaves out

- A pour has no resistance of its own.
- Tracks do not couple with each other.
- Every inductance is that of a track over its nearest plane. A simulation
  should give the return path's own copper (its grounds) resistance only, so
  that the loop's inductance is not counted twice.
- Copper resistance is at 20 °C.
