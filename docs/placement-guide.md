# Placing a board the way a person does

The order an experienced layout engineer works in, and what Synth checks of it.
Agents that write a `.placement.layout.toml` follow the same list
(`synth-design-build`, and the MCP server instructions).

## The order

| Step | Do | Checked by |
| --- | --- | --- |
| 1 | Connectors, switches, holes and anything the enclosure fixes go to their edge first. | `E-SYNTH-DRC-024`, the `docking` row of the [placement judge](placement-judge.md) |
| 2 | Mark what is taken: antenna keepouts, and the area under a plug-in module (`covers`, below). | `W-SYNTH-DRC-037` counts it as used |
| 3 | Mark a lane for every fast pair, from its pins on the chip or module straight to its connector. Nothing noisy goes in a lane. | [`W-SYNTH-DRC-039`](diagnostics/W-SYNTH-DRC-039.md) |
| 4 | Power in a line from the plug: fuse, polarity protection, clamp, bulk capacitor, converter, beside the lanes and not across them. | [`W-SYNTH-DRC-034`](diagnostics/W-SYNTH-DRC-034.md), [`W-SYNTH-DRC-035`](diagnostics/W-SYNTH-DRC-035.md) |
| 5 | Each converter with its input capacitor, inductor and output capacitor as one tight block. | `W-SYNTH-DRC-021`, [`W-SYNTH-DRC-036`](diagnostics/W-SYNTH-DRC-036.md) |
| 6 | Each interface beside its own connector: ESD parts nearest the pins, then switch or level shifter, then capacitors. | [`W-SYNTH-DRC-038`](diagnostics/W-SYNTH-DRC-038.md) |
| 7 | Each chip with its decoupling capacitors, crystal and setting resistors, moved as one. | `W-SYNTH-PLACE-003`, `W-SYNTH-PLACE-008`, `W-SYNTH-DRC-021` |
| 8 | The rest spread over the free board, with channels left between blocks for routing. | [`W-SYNTH-DRC-037`](diagnostics/W-SYNTH-DRC-037.md) |
| 9 | Look at the picture before routing. | nothing: look |

Steps 3 to 7 come before step 8. Spreading a converter's parts to fill the board
makes it worse, so the block is spread, never its inside. An empty board is not
a fault either: `W-SYNTH-DRC-037` needs crowding *and* unused board.

## Lanes for fast pairs

Read where each pair leaves its chip or module, and put its connector on the
edge that faces those pins. The second CM4 carrier layout had the 3.3 V converter
between the module's Ethernet pins and the jack: the router took two pairs under
its inductor and a third the long way round the jack. Moving the power block
aside fixed all three without touching the router.

- A lane is the straight strip from the source pins to the connector, a few
  millimetres wider than the pairs in it.
- ESD parts for the pair sit in the lane, at the connector end. Nothing else does.
- The pair runs through the ESD part's pads, never past them with a branch back
  ([`W-SYNTH-DRC-042`](diagnostics/W-SYNTH-DRC-042.md)). Pick a part whose
  channels come in the same order as the pairs at the connector.
- Converters, inductors and their switching nodes stay out of it on every layer.
- A connector whose pins are in two rows needs the inner row brought out under
  its body to vias first; a router will not find that by itself.

## Copper to lay before the signals

An autorouter treats every gap as free board. A person lays these first:

- ground between a converter's pins and its exposed pad, on both sides, with the
  ground pin joined to it. No signal goes under the chip
  ([`W-SYNTH-DRC-040`](diagnostics/W-SYNTH-DRC-040.md),
  [`W-SYNTH-DRC-041`](diagnostics/W-SYNTH-DRC-041.md));
- a ground via or two at each power capacitor's own ground pad;
- the fast pairs, in their lanes.

After the wide copper areas are drawn, look again: an area drawn over a row of
pins can leave the ground pin beside it on an island.

## The area under a module

A compute module or other plug-in board covers parts of the board that no
footprint shows. Say so on the socket, in millimetres from the socket's centre
as it sits unrotated (left, top, right, bottom):

```synth
component J_CM4A: connector "hirose_df40c_100ds_0v4_51" covers "-30 -37 25 3"
```

The area turns and moves with the socket. Today only `W-SYNTH-DRC-037` reads it;
the placer does not yet keep parts out of it.

## A board with parts on both sides

Use the back when the top cannot hold the parts at a sane density, not to make
the two sides weigh the same. A person splits the parts by what they are:

| Goes on the top | Goes on the back |
| --- | --- |
| Connectors, switches, LEDs: everything a hand or a plug reaches. | Decoupling capacitors, directly under the chip pin they serve. |
| Chips, crystals, and anything tall or heavy. | Pull-up, pull-down and setting resistors, under the chip they set. |
| Each converter whole: chip, inductor, input and output capacitors, feedback parts. Its current loop stays on one side. | ESD parts, under the connector pins they protect, when the top beside the connector is full. |
| | Test points, and a coin cell holder. |

- The back is a set of tight clusters, each under the chip or connector it
  serves, with bare board between them. Do not spread back-side parts to fill it.
- A cluster on the back still follows steps 6 and 7: it is measured to the pad it
  serves, through the board.
- Leave the back clear under a fine-pitch connector or chip that needs its vias
  there, and under every through-hole part.
- Under a plug-in module the top is taken (`covers`) and the back is free: it is
  the natural place for the module's support parts.

Synth's own split, described in [double-sided assembly](double-sided-assembly.md),
balances the area of the two sides and does not yet follow this table. Pin the
side of each part in the placement sidecar (`layer = "bottom"`) to get it.
`W-SYNTH-DRC-037` judges only the top of such a board.

## Where this comes from

Steps 1 and 4 to 8 are common advice, for example in
[JLCPCB's placement guide](https://jlcpcb.com/blog/pcb-component-placement-guide-2026),
[Cadence's placement guidelines](https://resources.pcb.cadence.com/blog/2022-basic-pcb-component-placement-guidelines)
and [Altium's](https://resources.altium.com/p/where-do-they-all-go-pcb-layout-component-placement-guidelines).
They give few numbers. The limits in the checks are Synth's own, set against the
finished boards in `qualification/`. The rule against crowding beside unused
board is ours, from the first CM4 carrier layout. The two-sided split is how
finished single-board computers are built: the back of a Raspberry Pi 5 carries
passives in clusters under its chips, test points, and little else.

## Keeping a placement exactly as written

A hand edit (turn one part, drag another) should change that part and nothing
else. Set `keep_placement = true` at the top of `<design>.placement.layout.toml`
and pin every part with an absolute `x`, `y`, `rotation` entry:

```toml
schema_version = 1
keep_placement = true

[components.J1]
x = 10.0
y = 10.0
rotation = 90

[[outline]]
x = 0.0
y = 0.0
# ... the rest of the closed outline
```

The export then runs no placer, no legalisation and no outline fit. Every
pinned origin, rotation and layer is reproduced exactly. An overlap or a part
past the outline is reported as `W-SYNTH-PLACE-010` / `W-SYNTH-PLACE-011`
warnings and is never repaired. Without an `[[outline]]` the outline is fitted
once round the parts as given, so it follows an edit; add `[[outline]]` to freeze
the board edge. If any part has no absolute entry, the flag is ignored and the
placer runs as usual. The default (flag absent) is unchanged.
