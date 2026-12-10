# How far a part's value may be off (`value_range`)

A board is built from parts as they come, not as they are marked: a 10 µF
capacitor of ±20 % holds anything from 8 to 12 µF. A board that only works with
every part at its marked value works on the bench and fails in a batch.

`synth dump-ir` gives every resistor, capacitor and inductor a `value_range`, so
a simulation can try the board with its parts at their extremes:

```json
"value_range": { "low_pct": 20.0, "high_pct": 80.0, "from": "design" }
```

`low_pct` and `high_pct` are the percent below and above the marked value.
`from` says where the range comes from. The first of these that states one is
used:

| `from` | Where | Example |
|---|---|---|
| `design` | A `tolerance` property, or a percent in the value | `tolerance "+80%/-20%"`, `value "10k 1%"` |
| `part_number` | The tolerance letter of a Yageo or Panasonic chip resistor | `RC0603FR-0710KL` is ±1 % |
| `part` | The part's `value_tolerance_pct` in the library | `value_tolerance_pct = 10.0` for a `K` capacitor |
| `assumed` | Nothing states it: the kind's usual tolerance | ±5 % for a resistor, ±20 % for a capacitor or inductor |

A generic library part (`c_generic_0603`, `r_generic_0402`, …) has no tolerance
of its own, because that depends on what is bought. State it in the design when
it matters: an assumed range is reported as one.

Checks that must never assume, such as the feedback divider check
(`E-SYNTH-POWER-013`), use only a stated range.

## In the library

```toml
[operating_conditions]
value_tolerance_pct = 10.0
```

A percent either way, above 0 and below 100, from the datasheet or the
tolerance letter of the part number (`K` ±10 %, `M` ±20 %, `J` ±5 %).
