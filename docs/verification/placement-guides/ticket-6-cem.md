# Ticket 6 — CEM aggressor/victim separation cost (flag, default off)

## Change

`crates/synth-place/src/cem.rs`:

- `cem_region_assign_with(board, usable, role_separation)` is the CEM body
  with the role cost chosen explicitly; `cem_region_assign` keeps the public
  signature and reads the flag.
- Flag: `SYNTH_PLACE_CEM_ROLE_SEPARATION`. Default off; anything except an
  empty value, `0` or `false` enables it.
- Inside the candidate loop, next to the existing 15 mm macro separation:
  every aggressor (`Noisy`) / victim (`Sensitive` or `TempSensitive`) macro
  pair in different declared groups pays
  `(10 mm - distance) * 100` when closer than 10 mm. Same-group pairs are
  skipped. The cost is a soft CEM seed cost; hard placement hints and
  keepouts are applied later by the legaliser and are untouched. The
  placer's `total_cost` is not involved.

## Tests

`crates/synth-place/tests/cem_tests.rs`:

- `the_role_penalty_moves_a_buck_and_a_sensor_ten_mm_apart` — an
  `lmr38010` buck (Noisy by pin) and a TMP117 sensor (TempSensitive by
  kind) in different groups, with 20 duplicated two-pin nets pulling them
  together so wirelength outweighs the generic macro separation.
  - flag off: **0.037 mm** (wirelength stacks the pair)
  - flag on: **10.82 mm** (>= 10 mm asserted)
  - `cem_region_assign` (the default wrapper) equals `_with(false)`, so the
    flag is off by default.

The four placement snapshots run through the production `place()` path,
which uses the analytical seed; all four pass unchanged:

```
test dense_board_above_the_review_budget_snapshot ... ok
test feather_m4_express_placement_snapshot ... ok
test secure_tracker_placement_snapshot ... ok
test sensor_logger_placement_snapshot ... ok
```

## Commands and counts

```
cargo test -p synth-place -p synth-drc -p synth-validate -p synth-mcp
passed=1074 failed=0 ignored=8 (exit 0)
  tests/cem_tests.rs: 3 passed

cargo fmt --check
exit 0
cargo clippy -p synth-place -p synth-drc -p synth-validate -p synth-mcp --all-targets -- -D warnings
exit 0
```

`cargo clean` run after the build.

## Open items

- 10.0 mm is the guides' "10 mm is too far"; the weight (100 per nm short)
  is a local choice that makes the cost beat wirelength on the test board.
- The cost compares macro hints only; it does not move parts itself, and a
  legaliser or hard hint can still put the pair close.
- CEM is not the production seed, so the flag only matters in the CEM A/B
  path.
