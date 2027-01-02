# Copper fills on one net (`pour`)

The router draws tracks. A net class sets their width (`trace_width`) and the
minimum the current needs (`current`), but where a track has to pass between
two pads the router necks it down to the fab minimum to fit. On a path that
carries the full load current, such as a FET's source to its current-sense
shunt, a millimetre of that neck can double the path's resistance.

A `pour` gives such a path copper the router cannot neck down:

```synth
pour "SHUNT_V" {
  around Q_VL, R_SH_V
  layers "F.Cu"
  margin 0.4mm
}
```

| Attribute | Meaning | Default |
|---|---|---|
| `around REF, …` | The parts whose pads on the net bound the fill. Required. | |
| `layers "F.Cu", …` | The copper layers to fill. | `F.Cu` |
| `margin <length>` | How far the fill reaches past those pads. | 0.4 mm |

The exporter writes one KiCad zone per layer on the net, covering the bounding
box of the named parts' pads on that net, grown by `margin` and kept 0.5 mm
inside the board edge. The zone:

- connects solidly to every pad of the net inside it (no thermal spokes),
- has priority 100, above the ground pours, so it wins where the two overlap,
- is filled after routing, so it clears the other nets' tracks and pads by the
  net class clearance and joins the net's own tracks wherever it touches them.

Only the named parts' pads on the net set the box. Other parts inside it keep
their own copper, so the fill can be cut by them. Check the result with
`synth copper` or KiCad's DRC rather than assuming the box is solid.

`pour` is a board-level statement. A `pour` inside a `module` body is not
lowered.

## Diagnostics

- [`E-SYNTH-PARSE-056`](diagnostics/E-SYNTH-PARSE-056.md): an unknown
  attribute, or no `around` list.
- [`E-SYNTH-POUR-001`](diagnostics/E-SYNTH-POUR-001.md): the net, a part or a
  layer does not resolve, or the margin is negative.

## Planes and signal layers

An inner layer that ground covers by half or more is a ground plane, and a
routed board with a signal track on one is not accepted: the track cuts a slot
in the copper that carries the return current of the signals above and below.

A layer may also be one for signals, with copper poured in the room the tracks
leave. Say so beside the layer count:

```synth
layers 6 signal "In3.Cu"
```

The layer is then typed for signals in the KiCad board, routers use it like any
other, and no check takes it for a plane. `synth import kicad` writes this for
each poured inner layer the designer routed signals on.
