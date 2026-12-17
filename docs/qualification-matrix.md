# Reference-board qualification matrix

Status: accepted, 2026-11-13. Covers #45, #95 and #98: every DRC verdict names the engine that produced its copper.

## The rule

A board is only release evidence when the same command sequence runs from one
commit and produces the same verdict:

```sh
synth check <board>.synth --json
synth drc <board>.synth --pretty
synth export-kicad <board>.synth --out <dir> --gerbers --drill --step --pnp
```

`--router <engine>` on `synth check` selects the engine its DRC and
manufacturing stages use; unset, the stages resolve their own engine and a
qualification run's `SYNTH_QUALIFY_ROUTER` pin still wins. CI installs the
engine before the matrix runs, so each row gets a real DRC verdict instead of
an availability report.

`synth drc` routes with the selected external engine, so its DRC column is a
verdict when that engine is installed and an availability report when it is
not:

- when an external engine is configured and available, its copper is routed,
  validated independently and DRC-checked as before;
- when no external engine is installed, the stage reports
  `router_unavailable` and the DRC column stays `unknown` — never a pass;
- a board with nothing to route (no nets, or every net on one pad) is a
  validated empty route: zero copper, real DRC counts, `pass` when KiCad
  agrees (#98).

The pin: `SYNTH_QUALIFY_ROUTER=kicad-routing-tools` names the engine a
qualification run records. A row can set `router` to use another engine for
that board only; the harness then pins that engine for the row. A pin outranks the `--router` flag, so a pinned run
gets the pinned engine or an honest `router_unavailable` — never copper from
an engine its record does not name.

Manufacturing is fail-closed on routing: `synth check --fab` and
`synth export-kicad` need a validated external route. Without an engine
installed the manufacturing stage reports `unknown`/`router_unavailable`, which
is an **unavailable** check, not a clean one.

## Matrix status

`qualification/matrix.toml` is the source of truth; this table summarises it.
`expect` is the release gate (source and DRC), `expect_fab` the manufacturing
stage under `--fab`.

| Row | Class | `expect` | `expect_fab` | Notes |
|---|---|---|---|---|
| `hello` | A | pass | unestablished | Empty board; routes trivially (#98). |
| `env_logger` | A | fail | unknown | Source fails with E-SYNTH-COMP-005 (obsolete `bme680_env`) and E-SYNTH-PROG-002. |
| `sensor_logger` | A | fail | unknown | Source fails with E-SYNTH-PROG-001 (no reachable programming interface). |
| `placement_and_diff_pair` | C | fail | unknown | Source fails with E-SYNTH-POWER-009 (regulator input outside its operating range). |
| `ref_ldo_sensor` | A | fail | unknown | Negative: E-SYNTH-VALUE-001. |
| `ref_crystal_mcu` | A | fail | unknown | Negative: E-SYNTH-COMP-002, E-SYNTH-CONNECT-001, E-SYNTH-VALUE-001. |
| `ref_usb_cdc` | B | fail | unknown | Negative: E-SYNTH-COMP-002, E-SYNTH-CONNECT-001, E-SYNTH-VALUE-001. |
| `secure_tracker` | D | fail | unknown | Negative: E-SYNTH-COMP-002, E-SYNTH-CONNECT-001, E-SYNTH-VALUE-001. |
| `negative-broken-mcu-board` | A | fail | unknown | Negative: E-SYNTH-CONNECT-001, E-SYNTH-NAME-001, E-SYNTH-PROG-001, E-SYNTH-VALUE-001. |
| `ble-node` | B | pass | not declared | Loads the row's `reproduce/user-registry`; routed with KiCadRoutingTools. |

Skipped rows, each with its `skip_reason` in the matrix: `i2c-sensor-node`,
`protected-power-entry`, `irrigation-controller`, `buck`, `usb-uart`,
`rtd-afe`, `multirail-compute-node`, `ice40-bga-node`, `ice40-hdmi-node`,
`ice40-sdram-node`, `din-io`, `estop-negative` and `cm4-carrier`.

## What CI does

The `Reference Board Qualification` workflow (`.github/workflows/qualification.yml`)
runs the Rust harness `crates/synth-cli/tests/qualification_matrix.rs` over
`qualification/matrix.toml`, in a KiCad 10 container, on pushes to `main` and on
pull requests that touch the compiler, registry, qualification corpus, examples,
fixtures, the router glue under `tools/`, the routing-engine installer or the
toolchain (a workflow-level path filter). Its one job, `Qualification matrix`,
runs `synth check <board> --fab --json` (`SYNTH_QUALIFY_FAB`) for every row and
compares:

- the source/DRC gate with the row's `expect`. A negative row fails at the
  source gate, so a compiler change cannot silently widen what a board may
  declare;
- the manufacturing stage with `expect_fab`; a row declaring
  `expect_fab = "unestablished"` is observed and recorded, never compared.

A `--fab` run reports the same source and DRC stages as a plain one, so a
second, source-only job would only build and route every board again.

The job sets `SYNTH_QUALIFY_ROUTER=kicad-routing-tools`, so each verdict names
the engine that produced it, with KiCadRoutingTools pinned to the revision the
corpus was routed with. A corpus route takes minutes, so the job raises the check
gate's per-stage budget with `SYNTH_CHECK_STAGE_BUDGET_SECS`; a parse-and-print
budget would report `unknown` for a board that is fine.

Each row is held to the inputs it was measured on:

- `fixture_sha256` pins the board source and its layout sidecars, so a changed
  board must be re-measured before its verdict means anything;
- a row the corpus cannot run on this code declares `skip_reason`: it is
  recorded in the results and named in the job log, never silently dropped;
- `expect_source_codes` lists the diagnostics a negative row must produce.
- `user_registry` names a Tier-2 part overlay, relative to the board directory, that the harness loads through `SYNTH_USER_REGISTRY_DIR` for that row.

Results are uploaded as `qualification-results` and `qualification-results-fab`
(`results.json`, one record per row, with the registry qualification report), so
a reviewer can see what was checked.

## What only a human can check (review handoff)

The matrix proves the pipeline: source → schematic → PCB → native ERC/DRC →
manufacturing package, with hashes and machine-readable records. It cannot
prove the things a board review exists for. Every board's README
(`qualification/*/*/README.md`) carries these as open gates, and a board
is not "qualified" until a named person has signed each one:

- **Visual review.** Schematic readability (no wire-through-text, no
  ambiguous crossings, readable silkscreen labels), footprint land patterns
  against the datasheet drawings, and the routed copper's sanity — the
  renderer and the schematic visual loop help, but the judgement is human.
- **Assembly review.** BOM orderability and alternates, pick-and-place
  orientation and fiducials, panelization and depaneling, solder-joint risk
  (thermal reliefs, paste coverage on large pads), and parts with no source
  at the chosen fab.
- **SI/PI review.** Signal integrity the geometry gates cannot see: edge
  rates against trace topology, return-path continuity for fast edges
  (the advisories the router records are advice, not proof), decoupling
  adequacy, and supply sequencing. The buck board's return-via advisories and
  the sensor node's accepted `edge_rate slow` advisories are examples that
  need this sign-off.
- **Thermal review.** Regulator and converter dissipation against the
  copper's real ability to spread it, the thermal via arrays (the buck
  board's 2×3 array against the manufacturer's 4×3 example), and ambient
  assumptions for the intended enclosure.
- **Fabrication review.** The process claims: layer stack, controlled
  impedance, filled/capped vias, surface finish, soldermask and silkscreen
  choices — and, when the board declares a process requirement, that the
  ordered panel actually carries it.

The gate verdict in `release.json` covers only Synth's own routing and export
gates; its `gate_scope` field says so. Nobody may widen that scope without a
human record.

## Corpus coverage

`qualification/` holds the versioned corpus the matrix runs. Skips verified
on 2026-11-13 (KiCad 10.0.8, KiCadRoutingTools 9399bfb, FreeRouting 2.4.1).
CI now pins KiCadRoutingTools ebc832a (v0.24.2); the `ble-node` row was
verified there on 2026-12-04, and the skipped rows were not re-run at it:

| Row | Class | Runs as |
|---|---|---|
| `class-a/negative-broken-mcu-board` | A | negative test: the source gate must fail with the planted diagnostics |
| `class-a/i2c-sensor-node` | A | the source and DRC gate must pass; manufacturing is unestablished |
| `class-a/protected-power-entry` | A | the source gate fails with unknown part and undefined pin: its P-FET and TVS are in the board's own `reproduce/user-registry`, which the gate does not load |
| `class-b/buck` | B | cannot run: the DRC stage is unknown and the manufacturing gate fails on this branch (see the row's `skip_reason`) |
| `class-b/usb-uart` | B | cannot run: the source gate rejects it with E-SYNTH-POWER-010 (see the row's `skip_reason`) |
| `class-b/rtd-afe` | B | cannot run: the route does not validate (13 blocking findings; see the row's `skip_reason`) |
| `class-b/ble_node` | B | runs, expect `pass`: KiCadRoutingTools routes it, KiCad DRC 0 errors and 0 unconnected; loads its unreviewed parts from the row's `user_registry` |

A row that cannot run is recorded by the runner and named in the job log;
its `skip_reason` says exactly what blocked it and what would lift it. The
Class C and Class D rows the capability classes define have no boards in the
corpus yet; when a board lands, it gets a row here and the matrix runs it —
no new harness is needed. `hello` is a fixtures board, not a corpus row; its
trivial empty route is covered by the CLI integration tests.
