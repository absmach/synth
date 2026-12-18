# Placement preflight: validate knows whether the parts pack

**Status:** implementation note, 2026-11-25.

## Why

`synth validate` used to judge the source, the netlist and the board estimate.
None of those runs the placer. The CM4 carrier passed validate with zero
blocking diagnostics, then failed an hour later in `synth place` with
`E-SYNTH-PLACE-002` on `TP_NEXTRST`: the greedy packing had boxed itself in on
a 148 × 108 mm canvas. The parts, the hints and the canvas were all visible to
validate; the placer just never looked.

The second half of the same failure was the placer's verdict. `E-SYNTH-PLACE-002`
says "this ordering failed on this canvas", not "no legal placement exists". A
hard hint or a few millimetres of canvas can be the difference, and nothing
retried.

## What validate does now

`synth validate` stays cheap by default. It reports the #513 board estimate
(`W-SYNTH-BOARD-004`) and the hard-hint warning (`W-SYNTH-BOARD-005`); when the
board carries a hard placement hint it adds one info line saying to run
`--placement-preflight`. That flag runs the real placer through the bounded
ladder in `synth_place::place_legal` and reports what it finds; the search
costs minutes on a dense board, so it is opt-in. `synth_validate` exposes the
same option as `placement_preflight`.

The ladder, in order:

1. **The production solve**, hints as written. A board that already places is
   returned unchanged, so nothing that worked before moves.
2. **A fixed canvas**: the declared `outline` when there is one, else the board
   estimate from `W-SYNTH-BOARD-004`. The estimate is the size the parts need,
   not the size the greedy search happened to build.
3. **The hint levels** on that canvas: as written, every hard hint demoted to
   soft, every hint dropped except a connector's edge, then every hint
   dropped. Each level reports exactly which hints it relaxed.
4. **Canvas growth** in 1.2×, 1.4×, 1.7× and 2× steps and never past 300 mm a
   side. The estimate is tried before the growth when the declared outline is
   smaller than it, and the steps multiply the larger of the declared outline
   and the estimate on each axis, so every step is a size the parts could
   fill.

A connector's `edge` is where the enclosure puts it, so it stays hard through
step 3. Only the last level drops it, and the diagnostic then names it.

Every attempt is bounded by an attempt ceiling (25 solves). The opt-in
preflight adds a wall-clock budget (60 s), checked between attempts: one solve
cannot be interrupted, so a board that places slowly can overrun it, and the
first rung (the production solve) has no internal deadline. The export and
RePlAce fallbacks run with no wall-clock budget (`LegalOptions::fallback`), so
their output does not depend on machine speed.

### Severities

| Result | Severity |
| --- | --- |
| Placed as written, review passes | info, with the placed board size |
| Placed after relaxing a hint or growing the canvas | warning, naming every relaxed hint, every canvas tried and the final size |
| Placed, but the visual review requires revision | info, with the revision named |
| No placement on any canvas, hint level or growth step inside the budget | error `E-SYNTH-PLACE-002`, naming the part, its hint, the canvases tried and the size the parts need |
| The budget ran out before the ladder finished | warning: the board was not proven either way |

An error means the ladder exhausted every combination it was allowed, not that
a mathematical proof exists.

### One fallback policy

`synth place`, the export and the RePlAce fallback share
`synth_place::fallback_placement`: no wall-clock budget, a declared outline is
kept and never grown, a sidecar (the author's floorplan) gets no fallback. So
`synth export` places a declared-outline board the same way `synth place`
does. When the ladder softened or dropped a hint the source declared **hard**,
`synth place` still prints the placement and the note but exits 1, and prints
`W-SYNTH-PLACE-004` on stderr; the export returns the placement with the same
warning in `ExportResult.warnings`. Relaxing a soft hint stays a note.

### The passive fallback

A passive packs from the hull boundary first and, when every boundary candidate
is illegal, from eight compass and diagonal rays around its target at the
0.5 mm pitch. The rays stop at 49.5 mm and miss the pockets between them, so a
dense canvas can leave one legal slot that no probe sees. When every rung of a
solve pass has failed for want of a legal position, a single solve runs once
more and, after the rays, tries every other 0.5 mm anchor the canvas allows,
upright and turned 90 degrees, nearest first (ties broken by `dy`, then `dx`).
A board that packed as written never reaches that second pass, so its placement
is unchanged. The export's candidate sweep (several margins and seeds, one
winner) runs as written first and retries with the ring only when no entry
placed, so a sweep that already has a winner keeps it.

The ray points go before the grid, so the slot found is the nearest of the
pockets the rays missed, not always the nearest legal slot on the canvas: a ray
point beats a closer pocket that sits off the rays. A part with a decoupling
distance prefers a slot within it, on the retry as on the first pass: any slot
within the limit beats a nearer one beyond it. When none is within the limit the
nearest legal slot stands, and the review reports the achieved distance against
the limit. Any other passive may land anywhere on the canvas on the retry.

A board that places on the retry may place on a later canvas or a relaxed hint
level, and the report names that rung; a retry that lets a board place earlier
than the ladder would have can therefore change that board's placement. The
fixed-canvas path keeps the as-written search, so the ladder's rungs do not
change. The second pass is the price on a board that fails as written. When the
retry fails too, `E-SYNTH-PLACE-002` keeps the as-written blocker, adds the
retry's probes to the `tried` count, and names the retry's blocker when it is a
different part.

## Test points

**Test points are placed after all other parts, nearest free spot to their
net, never a hard failure.** A wired `testpoint` is not a feasibility
constraint. It stays in the packing order while it fits, so a board that
already places comes out exactly as it did before; when the solve fails, it
retries with every wired test point removed, then places them after the
circuit and the board features. The deferred pass searches the whole usable
rectangle, ordered by pad-to-pad distance to the pins on the probe's own net,
on the top side first and the bottom side second; a through-hole part or a
mounting hole blocks both sides, and so does every keepout. An explicit
`near`, `edge` or `region` hint is kept: the search runs inside the hint's
hard region first. When neither side has a free cell the nearest cell is used
anyway and the review warns, naming the probe. The probe stays in the
schematic and the BOM; only its position was deferred, so dropping it would be
worse than a courtyard collision the author can see.

The limit is plain: late placement shortens the stub, but it does not make the
route pass the point. The probe is still a pad on its net, and a router that
never reaches that pad leaves it unconnected. Inserting the probe on already
routed copper is the better method and is a later step. `test_point_stubs`
reports each probe's pad-to-pad distance as the stub-length proxy.

## The sidecar

`synth validate` resolves `<design>.placement.layout.toml` (or the deprecated
shared name) the same way `synth place` and the export do, and reports two
placements when one exists:

- **the sidecar placement**, with its size, dead area, gate failures, review
  verdict, and how many parts the sidecar pins. A stale sidecar that omits
  newly added parts says so; those parts are solved from scratch.
- **a from-scratch placement**, through the same bounded ladder, so a poor or
  stale floorplan is visible before an export depends on it.

The from-scratch run ignores the sidecar entirely. If the sidecar cannot be
applied at all, its diagnostic is a warning and the from-scratch result decides
the verdict.

## `place_with_replace`

The RePlAce seam used to build its fallback with `place_with_export_sweep`
before it tried anything, and returned that fallback immediately when the board
carried a hard `near` hint. A hard-hinted board therefore never reached the
solver: the sweep's own failure was the seam's answer.

The order is now the one the name promises. A board with any hard `near` hint
is vetoed to the default path before RePlAce runs: the solver's
`hard_anchor_positions` does not hold a hard-`near` part, and nothing after the
legalizer checks the distance, so running RePlAce there could break the hint
without a diagnostic. Anchoring those parts in the solver is a separate
change. For the boards that reach it, RePlAce runs first, with the hints as
written. The export sweep is built only when the solve is refused, and if
the sweep cannot pack the board either, the bounded legal ladder runs as the
last resort. `SYNTH_PLACE_REPLACE=1` reaches the solver on hard-hinted boards.
When the default arrangement cannot pack the board at all there is no seed for
RePlAce: the relaxed fallback is returned directly, because it is already the
legal placement the caller asked for, and an oversized seed only spends minutes
in a solver whose legalizer then refuses it.

## The 96-part rule budget

`REVIEW_BUDGET_PARTS = 96` bounds the rule search inside `place()` itself, not
only inside the preflight. Above 96 parts the rules run with 32 review
evaluations, one cohesion round, five push-apart passes and two packings, and a
rule that spends its last review reverts. That is what turns the clean
carrier's >900 s run into 146 s. It also means **`place()` and the export can
arrange a board above 96 parts differently from before this bound**. The three
reference placement snapshots are 31, 25 and 62 parts, below the threshold;
`dense_board_above_the_review_budget_snapshot` (103 synthetic parts) pins the
bounded path. Boards at or below 96 parts are unchanged.

The keep/drop decision after the rules is not part of the budgeted search: one
review is always allowed for it. Once the 32 reviews are spent `findings()`
returns a sentinel no arrangement can match, so without that exemption the
final check read the spent budget as a new finding and restored the
spacing-only placement, silently dropping connector docking and group
cohesion. The snapshot is unchanged: the rules do not spend the budget on
`dense_101`.

## What the preflight does not do

- It does not replace the visual review, the judge or the fitness report; it
  only reports their verdict.
- It does not prove routability. A legal placement is a packing result.
- It does not choose a sidecar. It reports both placements; the author decides.


## Measured

**Measured before the whole-ring retry (#562): do not compare a post-fix run
against these tables.**

**2026-11-25, code `ef8e8492`, synth 0.1.4, rustc 1.100.0 (0ef1bc386 2026-11-09),
cargo 1.100.0 (3acc79c0c 2026-11-05), kicad-cli 10.0.7.** The board is the
committed CM4 carrier from `origin/syn-407-rebased` (c991a084), extracted with
`git archive` into a scratch directory and run with the `synth` built from the
commit above. The branch worktree was not touched. The design carries ten
pre-existing ERC errors (nine `E-SYNTH-COMP-002` undefined pin, one
`E-SYNTH-PROCESS-002`), so `synth validate` exits 1 in both runs; none of them
is a placement diagnostic.

### Validate, with and without the sidecar

| Run | Preflight diagnostics | Time |
| --- | --- | ---: |
| sidecar present | warning `W-SYNTH-PLACE-004` "placement sidecar": 108.4 × 81.3 mm (8 809 mm²), dead area 5.7 %, 112 gate failures, pins 184 of 184. info `W-SYNTH-PLACE-004` "placement preflight": 169.6 × 169.6 mm (28 758 mm²), dead area 43.4 %, 97 gate failures, 6 solves, canvases 141.3 × 141.3 (four times) then 169.6 × 169.6, 60 s budget, review requires revision | 185.7 s |
| sidecar absent | info `W-SYNTH-PLACE-004` "placement preflight": the same 169.6 × 169.6 mm line; no sidecar line | 152.9 s |

The estimate is 141.3 × 141.3 mm (19 971 mm²), the #513 number. The four
141.3 mm attempts are the four hint levels; the fifth attempt is the 1.2×
canvas, where the placement succeeds with the hints as written.

### Placements

| Placement | Board (mm) | Area (mm²) | dead_area_ratio | gate_failures | Review | Time |
| --- | --- | ---: | ---: | ---: | --- | ---: |
| committed manual floorplan (sidecar, 184/184 pinned) | 108.38 × 81.28 | 8 809.1 | 0.0572 | 112 | requires revision | 45.2 s |
| from-scratch, legal ladder | 169.58 × 169.58 | 28 758.2 | 0.4364 | 101 | requires revision | 29.5 s |
| committed PCB Edge.Cuts (reference) | 100.0 × 80.0 | 8 000.0 | — | — | — | — |

The from-scratch board is 3.26× the manual floorplan's area and 7.6× its dead
area share. The ladder did not relax a hint (`level AsWritten`, `dropped []`);
it grew the canvas from 141.3 to 169.6 mm. That is a legal placement, not a
better floorplan.

`place_with_replace` with `SYNTH_PLACE_REPLACE=1`: the default baseline fails
on `D_ETH2` at 148 × 108 mm, the relaxed fallback is returned with
`fell_back = true`, and the result is the same 169.58 × 169.58 mm placement
(28 758.2 mm², dead 0.4364, 101 gate failures, review requires revision). Time
226.0 s, most of it the export sweep inside the fallback. RePlAce itself is not
seeded because there is no baseline arrangement to seed it from.

### Test points

From-scratch placement, where the late probe pass runs. All eleven probes are
on the top side, all found a free cell, and no probe was placed at the
nearest-cell fallback.

| TP | nearest pad | mm | side | free cell |
| --- | --- | ---: | --- | --- |
| TP_5V | `C_HDMI_VCCB.p1` | 13.90 | Top | yes |
| TP_3V3 | `R_VBUS.p1` | 7.40 | Top | yes |
| TP_1V8 | `C_OUT8.p1` | 20.50 | Top | yes |
| TP_CM4_3V3 | `J_CM4A.p86` | 27.44 | Top | yes |
| TP_CM4_1V8 | `J_CM4A.p90` | 34.51 | Top | yes |
| TP_RUN_PG | `J_CM4A.p92` | 27.00 | Top | yes |
| TP_NEXTRST | `J_CM4A.p100` | 20.00 | Top | yes |
| TP_GLOBAL_EN | `C_GEN.p1` | 7.39 | Top | yes |
| TP_PG5V | `U1.pg` | 31.73 | Top | yes |
| TP_PG3V3 | `R_PG2.p2` | 27.79 | Top | yes |
| TP_PG1V8 | `R_PG3.p2` | 7.17 | Top | yes |

Sidecar placement: the sidecar pins all 184 parts, so these are the manual
positions. `TP_5V` is the one probe the review reports as having no free spot.

| TP | nearest pad | mm | side | free cell / review |
| --- | --- | ---: | --- | --- |
| TP_5V | `D_HDMI5.vcc` | 27.70 | Top | review: no free spot (sidecar-pinned) |
| TP_3V3 | `U4.vdda33_3` | 4.87 | Top | yes |
| TP_1V8 | `L3.p2` | 19.74 | Top | yes |
| TP_CM4_3V3 | `J_CM4A.p86` | 30.22 | Top | yes |
| TP_CM4_1V8 | `J_CM4A.p90` | 31.67 | Top | yes |
| TP_RUN_PG | `J_CM4A.p92` | 53.48 | Top | yes |
| TP_NEXTRST | `J_CM4A.p100` | 45.42 | Top | yes |
| TP_GLOBAL_EN | `R_GEN.p2` | 42.59 | Top | yes |
| TP_PG5V | `R_PG.p2` | 30.13 | Top | yes |
| TP_PG3V3 | `R_PG2.p2` | 29.49 | Top | yes |
| TP_PG1V8 | `R_PG3.p2` | 31.36 | Top | yes |

The stub lengths are a proxy: late placement shortens the stub but the router
still has to reach each pad. `TP_RUN_PG` at 53.48 mm in the sidecar and
`TP_CM4_1V8` at 34.51 mm from scratch are the two longest.

### Test counts

The full scoped suite (`cargo test --no-fail-fast -p synth-place -p
synth-validate -p synth-cli`) ran 736 tests: 736 passed, 0 failed, 14 ignored
across 66 targets — synth-cli 157, synth-place 336, synth-validate 243. The
14 ignored are the pre-existing `#[ignore]` report tests. Two later changes
(the 60 s budget and the unseeded-RePlAce return) were re-run on their own
targets: `synth-place --test replace` 4, `synth-place --lib legal::` 4,
`synth-cli --test placement_preflight` 4, `synth-validate --test hard_hints`
12, all passing.

`cargo fmt --all -- --check` and `cargo clippy -p synth-place -p synth-validate
-p synth-cli --all-targets -- -D warnings` are clean.

### Golden hashes and CI

No golden was regenerated. The placement snapshots
(`crates/synth-place/tests/snapshots.rs`, 10 passed) and the board-estimate
fitted-dimension tests (`crates/synth-validate/tests/board_estimate.rs`, 18
passed) are unchanged; the three unstable `place()` boards have no test
points, so the probe deferral does not move them. `fixtures/kicad-reference/`
and `qualification/**/SHA256SUMS` are untouched. `timeout 1800 cargo test
-p synth-kicad --no-fail-fast` on `3f9e7b80` reached the lib unit tests plus
20 of the 36 test targets before the cap, so the remaining 16 were run in
follow-up invocations: **432 passed, 2 failed, 2 ignored** across all 37
targets. `replace_seam_export` is 3/3 and `placement_hints_pcb` 6/6, the two
targets the export fallback touches. The two failures are
`golden_svg::reference_schematics_match_golden_fingerprints` (local-only: the
live sheets differ from their golden fingerprints by 29 rendered paths; not
regenerated) and
`schematic_paper::every_standard_paper_reaches_the_exported_schematic`
(`paper = "A5"` exports as A4; `crates/synth-kicad/src` differs from
upstream/main only in `export.rs`, so this is not from the export fallback).
`placement_spacing_labels` timed out at 900 s in the debug run and passes in
release (1 passed, 509 s). CI (`.github/workflows/ci.yml`) is unchanged: the
same fmt, clippy and test commands, run here scoped to the touched crates.


### Clean carrier: 121 parts, 2026-11-26

**Code `a5c65fe6` (rebased onto upstream/main `31c37393`), synth 0.1.4, rustc
1.100.0 (0ef1bc386 2026-11-09), cargo 1.100.0 (3acc79c0c 2026-11-05),
kicad-cli 10.0.7.** The board is
`qualification/class-d/cm4-carrier-clean/cm4_carrier.synth` from
`origin/syn-407-clean` (e0d142fe), extracted with `git archive` into the
scratchpad. It runs against that branch's own `registry/parts` (the nine CM4
parts it imports from `origin/syn-407-rebased`) with `XDG_DATA_HOME` empty,
so a user Tier-2 part cannot shadow a shipped one. 121 parts; estimate
124.8 x 124.8 mm (15 581 mm²).

| Run | Result | Time |
| --- | --- | ---: |
| `synth validate` | exit 1: one `E-SYNTH-PROCESS-002` (below), 49 warnings, no placement error. Preflight info: 153.7 x 114.7 mm (17 629 mm²), dead area 41.7 %, 45 gate failures, review requires revision; stopped on the production rung, attempt 1 | 183.4 s |
| `synth place` | exit 0; 121 parts; 153.68 x 114.72 mm (17 629.4 mm²) | 146.4 s |

#### Where the 900 s went

The first rung is the production solve with the hints as written, and it is
what cannot be interrupted: the 60 s ladder budget is checked between
attempts, not inside `place()`. On this board the greedy packing itself was
fast (about 4 500 grid cells, 0.2 s). The time was in what follows it:
`refine_placement` took 18–32 s, and `default_rules` dominated. The review
(`describe_placement` through `finding_keys`) runs once per candidate edge in
`usb_to_edge` and once per packing in `groups`, and `State::groups` called its
push-apart `relax()` (up to 200 passes) without converging: one call took
86.5 s, and the rule retry sweep called `groups` again for every fallback. On
the upstream build that ran past 900 s and wrote nothing.

The bound (commit `a5c65fe6`) is deterministic and applies only above 96
parts: 32 review evaluations, one cohesion round, five push-apart passes, two
packings, and the first arrangement instead of the retry sweep. A rule that
spends its last review sees a sentinel finding and reverts, so a half move is
never kept. Boards at or below 96 parts keep the unbounded search; the three
placement snapshots are byte-identical (10 snapshot tests pass).

#### Test points

All three are on the top side, all found a free cell, and none used the
nearest-cell fallback.

| TP | nearest pad | mm | side | free cell |
| --- | --- | ---: | --- | --- |
| TP1 | `C_5V8.p1` | 12.75 | Top | yes |
| TP2 | `C_VDD5.p1` | 11.96 | Top | yes |
| TP3 | `U_CM4_A.p74` | 4.35 | Top | yes |

#### Why the carrier reported ten ERC errors

`origin/syn-407-rebased`'s `cm4_carrier.synth`, run with the shipped registry
and the default user registry, reported nine `E-SYNTH-COMP-002` and one
`E-SYNTH-PROCESS-002`. Neither is a board defect.

- **Nine undefined pins, all on `U12` (the RTC):** `scl`, `sda`, `vdd`,
  `clkoe`, `osci`, `osco`, `int`, `vss`, `ep`. The design's part is
  `registry/parts/ic/pcf85063atl.synth.toml`, whose pins are lower case and
  include `vdd` and `ep`. The user Tier-2 file
  `~/.local/share/synth/registry/parts/pcf85063atl.synth.toml` shadows it
  with an auto-repaired copy whose pins are `OSCI`, `OSCO`, `CLKOE`, `INT`,
  `VSS`, `SDA`, `SCL`, `NC` and `pad`: no `vdd`, no `ep`. The shadow wins and
  the design's names do not resolve. With `XDG_DATA_HOME` empty the nine
  diagnostics disappear.
- **The process error:** the design declares `manufacturer "jlc-hdi"` and
  `requires via_in_pad`; this build resolves the name to `jlc-standard` and
  reports the requirement as unsupported. `jlc-hdi` is defined in the carrier
  branches' own code (`crates/synth-validate/src/lib.rs`,
  `crates/synth-geometry/src/profile.rs`, `crates/synth-router/src/contract.rs`),
  not in this branch or upstream `31c37393`, so it is the synth build, not the
  registry or the board. A build from `syn-407-clean` carries that code; it
  was not built here.

#### After the rebase

`cargo fmt --all -- --check` is clean, `cargo clippy -p synth-place
-p synth-validate -p synth-cli --all-targets -- -D warnings` is clean, and
the scoped suite ran 739 tests: 739 passed, 0 failed, 14 ignored across 66
targets — synth-cli 159, synth-place 337, synth-validate 243. The rebase onto
`31c37393` had no textual conflicts.

### Preflight cost: default vs `--placement-preflight`

**2026-11-26, the #520 fix round on top of `54991361`, synth 0.1.4, rustc
1.100.0, cargo 1.100.0.** Same archives and registries as above, with
`XDG_DATA_HOME` empty.

| Board | default `synth validate` | `--placement-preflight` |
| --- | ---: | ---: |
| clean carrier, 121 parts | 28.3 s | 152.9 s |
| CM4 carrier, 184 parts | 106.5 s | 390.7 s |

The default run keeps the source, netlist and schematic checks plus the
estimate and hard-hint warnings. The opt-in run adds the placer. On the clean
carrier it reports 153.7 x 114.7 mm, dead 41.7 %, 45 gate failures, review
requires revision. On the CM4 carrier it reports the sidecar at
108.4 x 81.3 mm (dead 5.7 %, 112 gate failures) beside a from-scratch
169.6 x 169.6 mm (dead 43.6 %, 101 gate failures).

## See also

- [`docs/diagnostics/W-SYNTH-PLACE-004.md`](diagnostics/W-SYNTH-PLACE-004.md)
- [`docs/diagnostics/E-SYNTH-PLACE-002.md`](diagnostics/E-SYNTH-PLACE-002.md)
- [`docs/diagnostics/W-SYNTH-BOARD-004.md`](diagnostics/W-SYNTH-BOARD-004.md)
  and `W-SYNTH-BOARD-005`: the estimate and the hard hints the ladder relaxes.
