# Placing a board the way a person does

The order an experienced layout engineer works in, and what Synth checks of it.
Agents that write a `.placement.layout.toml` follow the same list
(`synth-design-build`, and the MCP server instructions).

## The order

| Step | Do | Checked by |
| --- | --- | --- |
| 1 | Connectors, switches, holes and anything the enclosure fixes go to their edge first. | `E-SYNTH-DRC-024`, the `docking` row of the [placement judge](placement-judge.md) |
| 2 | Mark what is taken: antenna keepouts, and the area under a plug-in module (`covers`, below). | `W-SYNTH-DRC-037` counts it as used |
| 3 | Power in a line from the plug: fuse, polarity protection, clamp, bulk capacitor, converter. | [`W-SYNTH-DRC-034`](diagnostics/W-SYNTH-DRC-034.md), [`W-SYNTH-DRC-035`](diagnostics/W-SYNTH-DRC-035.md) |
| 4 | Each converter with its input capacitor, inductor and output capacitor as one tight block. | `W-SYNTH-DRC-021`, [`W-SYNTH-DRC-036`](diagnostics/W-SYNTH-DRC-036.md) |
| 5 | Each interface beside its own connector: ESD parts nearest the pins, then switch or level shifter, then capacitors. | [`W-SYNTH-DRC-038`](diagnostics/W-SYNTH-DRC-038.md) |
| 6 | Each chip with its decoupling capacitors, crystal and setting resistors, moved as one. | `W-SYNTH-PLACE-003`, `W-SYNTH-PLACE-008`, `W-SYNTH-DRC-021` |
| 7 | The rest spread over the free board, with channels left between blocks for routing. | [`W-SYNTH-DRC-037`](diagnostics/W-SYNTH-DRC-037.md) |
| 8 | Look at the picture before routing. | nothing: look |

Steps 3 to 6 come before step 7. Spreading a converter's parts to fill the board
makes it worse, so the block is spread, never its inside. An empty board is not
a fault either: `W-SYNTH-DRC-037` needs crowding *and* unused board.

## The area under a module

A compute module or other plug-in board covers parts of the board that no
footprint shows. Say so on the socket, in millimetres from the socket's centre
as it sits unrotated (left, top, right, bottom):

```synth
component J_CM4A: connector "hirose_df40c_100ds_0v4_51" covers "-30 -37 25 3"
```

The area turns and moves with the socket. Today only `W-SYNTH-DRC-037` reads it;
the placer does not yet keep parts out of it.

## Where this comes from

Steps 1 and 3 to 7 are common advice, for example in
[JLCPCB's placement guide](https://jlcpcb.com/blog/pcb-component-placement-guide-2026),
[Cadence's placement guidelines](https://resources.pcb.cadence.com/blog/2022-basic-pcb-component-placement-guidelines)
and [Altium's](https://resources.altium.com/p/where-do-they-all-go-pcb-layout-component-placement-guidelines).
They give few numbers. The limits in the checks are Synth's own, set against the
finished boards in `qualification/`. The rule against crowding beside unused
board is ours, from the first CM4 carrier layout.
