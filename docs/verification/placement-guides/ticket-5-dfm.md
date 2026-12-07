# Ticket 5 — orientation spread and pad-to-pad decoupling limit

## Change

`crates/synth-place/src/judge.rs` appends `orientation_spread` after
`hs_connector_reach`. It buckets placed parts by (declared group, part id),
counts each bucket's rotations, and reports how many sit off the majority
rotation (`limit: None`, `score: None`, `failures: 0`). A bucket needs at
least two parts to count.

`crates/synth-place/src/lib.rs` adds a warning line when the spread is
non-zero (review fix: only for a group with at least 2 parts off the majority
and more than 25 % of it; the judge row still reports every part): "N part(s) are rotated away from their group's majority
orientation".

W-SYNTH-PLACE-003 now uses the fitness pad-to-pad measurement:

- `synth_place::pin_pad_distance_mm(board, placement, (component, pin),
  (component, pin))` exposes the same footprint pad geometry `fitness.rs`
  uses.
- The default limit drops from 15.0 mm centre-to-centre (L1) to **3.0 mm
  pad-to-pad**, matching `fitness::SUPPORT_LIMIT_MM`. A part's declared
  `max_distance_mm` still overrides it.
- Review fix: the check now judges only the capacitors the cluster
  recogniser binds to an IC (`MemberBinding`), through
  `synth_place::fitness::support_pairs`, which builds the pad lookup once.
  Each pair uses its own limit (the part's `max_distance_mm`, else 3 mm
  decoupling and 5 mm rail/load), so W-003 and `fitness::support_distance`
  agree. `pin_pad_distance_mm` was removed.

## Tests

`crates/synth-place/tests/dfm.rs`:

- `three_leds_with_one_turned_ninety_degrees_have_spread_one` — three
  `led_green_0603` in one group, one at 90° → `orientation_spread == 1`,
  limited/scored fields `None`, placement unchanged, and no
  `describe_placement` orientation warning.
- `two_of_four_leds_turned_away_warns` — two of four at 90° warns with the
  count.

`crates/synth-validate/tests/placement_validation_test.rs`:

- `a_decoupling_capacitor_eight_mm_away_warns` — ATmega328P `vcc` and a
  100 nF 0603 placed 8 mm apart → `W-SYNTH-PLACE-003` (the old 15 mm rule
  would not have warned).

`tests/judge.rs` row order now ends `… hs_connector_reach,
orientation_spread`.

## Warning-count impact

**Superseded.** The table below was measured before the review fix above,
when W-003 walked every capacitor on the rail. It has not been re-measured
with the binding-based check.

The new default is much tighter than 15 mm centre-to-centre. A headless
`place_with_sidecar` + `validate_placement` audit on the shipped registry:

| board | old W-003 (15 mm L1) | new W-003 (3 mm pad-to-pad) |
| --- | ---: | ---: |
| `examples/sensor_logger` | 28 | 43 |
| `qualification/class-b/rtd-afe` | 23 | 46 |
| `qualification/class-c/ice40-hdmi-node` | 56 | 65 |
| `qualification/class-d/din-io` | 7 | 27 |
| `crates/synth-place/tests/fixtures/dense_101` | 0 | 4 |

`docs/layout-metrics.md` already records that 3 mm pad-to-pad "is not
satisfiable beside an IC" with the placer's 3 mm routing channel. These are
advisory warnings, not export gates, and the ticket asked for the fitness
constant; the false-positive cost is an open item below.

## Commands and counts

```
cargo test -p synth-place -p synth-drc -p synth-validate -p synth-mcp
passed=1073 failed=0 ignored=8 (exit 0)

cargo fmt --check
exit 0
cargo clippy -p synth-place -p synth-drc -p synth-validate -p synth-mcp --all-targets -- -D warnings
exit 0
```

`cargo clean` run after the build.

## Open items

- The 3.0 mm pad-to-pad default is the fitness support limit; the guides give
  no decoupling distance beyond "10 mm is too far".
- Majority rotation breaks ties by enum order (0°, 90°, 180°, 270°); a 2-2
  split reports two parts off.
- W-SYNTH-PLACE-003 now shares the pad geometry helper with synth-place. The
  `synth-validate` banner was amended: it no longer claims no shared code,
  only no shared placement decisions or check logic. A bug in the pad-offset
  convention is now invisible to the verifier.
- The 3 mm rule fires on every capacitor endpoint on the required-decoupling
  net, not only on cluster-bound caps, so the counts above are higher than
  `fitness`'s support failures. Binding the check to `MemberBinding` is the
  next step if the warning noise is unacceptable.
