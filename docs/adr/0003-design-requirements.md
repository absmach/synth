# 0003 — A board carries the requirements it was designed to

**Status:** accepted (2026-12-11)

## Context

Every check Synth runs asks whether a board is consistent with itself: the
netlist is connected, the copper is legal, a pin's rail is inside that part's
rating. None of them can ask whether it is the board that was wanted. A
weather station that runs from USB at 0–40 °C and one that runs from a Li-ion
cell at −20–70 °C can be the same consistent netlist; only one of them is
right.

Industry keeps that answer in a written spec (power source and range,
environment, size, interfaces), and design review traces each line of it to
the design. An LLM that writes a board from a chat message has no such spec:
the message is vague, the model fills the gaps silently, and nothing records
which gaps it filled.

## Decision

A board-level `requirements` block states what the board must meet:

```synth
requirements {
  supply usb 4.75V to 5.25V
  supply battery 3.0V to 4.2V assumed
  ambient -20C to 70C
  size 50mm x 30mm
  layers 2
  must "ESD protection on the USB data lines"
}
```

| Line | Meaning |
| --- | --- |
| `supply <name> <min> to <max>` | A power source the board takes, over its whole range (tolerance, a sagging cell). One per source. A single value states an exact supply. |
| `ambient <min>C to <max>C` | The air temperature the board works in. |
| `size <w> x <h>` | The largest board allowed, either way round. A board with no `outline` is laid out within it. |
| `size about <w> x <h>` | The size the board aims for. It sizes itself and may outgrow the target, with a warning (`W-SYNTH-REQ-007`). |
| `size fit` | No size binds the board: nothing it must fit. Its outline is fitted to the parts. |
| `layers <n>` | The copper layer count the board must use. |
| `must "<text>"` | A stated requirement Synth cannot express as a number yet. |

Any line may end in `assumed`: the value was inferred (by a person or a
model), not stated by whoever owns the board.

Each line is held to the design, and only to evidence Synth has:

- **Violated** is a blocking diagnostic (`E-SYNTH-REQ-*`), so the agent loop
  that re-runs validation repairs it like any other error.
- **Met** needs a check that ran and passed.
- **Unverified** says why not: no check exists yet (`supply`, `must`), a part
  has no rating to compare (`ambient`), or the board is not placed (`size`
  without an outline of its own). Unverified is never reported as met.
- A **limit** and a **target** differ. `size <w> x <h>` is a limit, for a board
  that must fit something: a board larger than it is violated, and one with
  no `outline` is laid out within it, so placement cannot quietly grow past
  it. `size about <w> x <h>` is a target, for a size that was guessed or is
  only preferred: the board sizes itself and a larger one is a warning
  (`W-SYNTH-REQ-007`) saying by how much. A product drafting the brief writes
  `size fit` unless the owner names something the board must fit, and then a
  limit. A guessed number, even as a target, only draws the board to a figure
  nobody needed; how large the parts make it is known once they are chosen.

`synth requirements <file>` prints the report: every line with its status, and
whether the brief is **complete**. A brief is complete when it states at least
one `supply` and an `ambient`, and nothing is `assumed`. A size is optional:
without one, as with `size fit`, the outline is fitted to the parts. A product
that builds the brief by talking to the user stops asking when Synth says the
brief is complete, not when a model thinks it is. `synth check` carries the same
report as a stage.

Part models gain `ambient_min_c` and `ambient_max_c` in
`[operating_conditions]`: the datasheet's operating ambient range. A part
without them leaves `ambient` unverified for that part; the range is never
assumed.

## Consequences

- A board without the block behaves exactly as before.
- The block is the contract later checks attach to: worst-case supply
  stress per pin reads `supply`, and netlist proofs read `must`.
- The registry has no temperature ranges yet, so every `ambient` starts
  unverified. Filling them is datasheet work, part by part.

### Typed system requirements (v1)

Inside the requirements block, `device "cpu" "processor" "part_a|part_b" 1`
requires at least one fitted, resolved part of the specified kind and one of
the explicitly allowed registry IDs. Separate alternatives with `|`. The
allowlist is authored by the designer and does not establish electrical
interchangeability. `link "data" "U1.pin" "J1.pin"` requires both named
pins to share a net. IDs must be unique within the block. Both forms accept
the trailing `assumed` marker.

The CLI JSON report and MCP validation response include system results and
SHA-256 bindings for the root source, serialized elaborated board and resolved
registry parts. Recompute after changes. A satisfied link establishes logical
connectivity only. It does not prove physical routing or signal integrity.
A required part that is not fitted, or a link whose pins share no net, is
violated. A named pin that does not exist, or a fitted part that did not
resolve, is unknown. Unsupported predicate versions cannot pass. Legacy `must`
text remains unverified.
