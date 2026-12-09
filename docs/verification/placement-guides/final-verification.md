# Final verification — placement guides

Run after the review fixes, on `noissue-placement-guides`.

## Tests

```
cargo test -p synth-place -p synth-drc -p synth-validate -p synth-mcp
passed=1102 failed=0 ignored=8 (62 test targets, exit 0)

cargo fmt --check
exit 0

cargo clippy -p synth-place -p synth-drc -p synth-validate -p synth-mcp \
  --all-targets -- -D warnings
exit 0

git diff --check
exit 0
```

Key counts inside that run: `tests/roles.rs` 12 passed, `tests/cem_tests.rs`
3 passed, `tests/flow.rs` 3 passed, `tests/dfm.rs` 2 passed,
`tests/judge.rs` 10 passed + 1 ignored, `emc::tests` 3 passed, and the four
placement snapshots unchanged. Two `known_gap_` tests record the unfixed
centre-to-centre and multi-connector limits.

## MCP placement gate audit

Headless `place_with_sidecar` + `describe_placement` over every `.synth` under
`qualification/`, `examples/`, `fixtures/designs/` and the place test
fixtures: 72 boards reached placement. Every board that gained a new role,
flow or orientation warning already had an old warning, so no board has
`old == 0 && new > 0`. **The pass → warn list is empty.** Boards with new
warnings and their counts are in `ticket-3-warnings.md`.

## Review fixes

- `cem.rs`: flag parsing split into `role_separation_enabled_from` with a unit
  test that does not touch the process environment; the integration default
  assertion is skipped when the variable is set. The evidence now says CEM is
  the production seed.
- `roles.rs`: the rail-load model skips parts whose `max_current_ma` is a
  supply budget (a downstream regulator no longer counts its output rating as
  draw), via `Part::supplies_a_rail`. Warning text says "centres", matching
  the centre-to-centre measurement; the stress test asserts the word. The kind
  fallback now also reads the resolved registry kind, so
  `ic "tmp117_temperature"` still gets the sensor roles.
- `synth-validate/src/placement.rs`: the banner says plainly that
  W-SYNTH-PLACE-003 is not independent of `synth-place`: `support_pairs`
  decides the IC/capacitor pairing and each pair's limit, so a recogniser bug
  shows up in both.
- `docs/diagnostics/W-SYNTH-DRC-026/027/028.md` added; `docs/placement-judge.md`
  lists the new rows.

## Known limits accepted for this PR

- All distances are centre-to-centre. Courtyard overlap can occur at the
  warning distances; the ticket's 2.0 mm test fixes the convention.
- `W-SYNTH-PLACE-003` moved from 15 mm centre-to-centre to a pad-to-pad
  limit on bound capacitors only (see `ticket-5-dfm.md`; re-measured after
  the review fix: 8/16/22/4/2 on the five audited boards).
- `hs_connector_reach` reports the nearest connector-to-IC pair on a declared
  pair; a pair with two connectors reports the nearer one.
- The separation queries are O(n²) and recompute cluster recognition per
  reading; fine at current board sizes, worth a cached territory map if judge
  moves into a placement loop.
