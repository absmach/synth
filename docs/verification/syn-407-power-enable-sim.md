# SYN-407 CM4 carrier: power-enable simulation evidence

> **Board revision.** The board-level findings in this file were written against 417 commit `52c508f2`. The fixes since then are listed in [syn-407-power-path-datasheets.md](syn-407-power-path-datasheets.md#status-after-the-417-fixes); the registry-field tables are unaffected.

Scope: the LMR33640 input UVLO divider on
`qualification/class-d/cm4-carrier/cm4_carrier.synth`, simulated by
`synth sim` from `cm4_carrier.sim.toml`. This is evidence for one enable
path, not for the board.

## Result

| Measure | Value | Limits | Source of the limit |
| ------- | ----- | ------ | ------------------- |
| `uvlo_on` at VIN_PROT 9.0 V | 1.22616 V | 1.2 … 1.26 V | LMR33640 SNVSB99C 7.5 ENABLE (page 6), `VEN-H` rising threshold |
| `uvlo_off` at VIN_PROT 8.3 V | 1.13079 V | 1.1 … 1.16 V | Same, `VEN-H` min/max less `VEN-HYS` 100 mV typ |

Both measures PASS. The limits are the registry fields
`enable_rising_v_min`, `enable_rising_v_max` and
`enable_hysteresis_v_typ` on `registry/parts/regulators/lmr33640.synth.toml`,
and the CM4 CLI test asserts the sidecar numbers against them.

## Commands

Run from the repository root. The empty data home keeps a user registry from
shadowing the checkout's parts.

```sh
export XDG_DATA_HOME=/tmp/xdg-empty
B=qualification/class-d/cm4-carrier

cargo test -p synth-cli --test cm4_carrier_board --test sim --test check_simulation
#   cm4_carrier_board 8 passed, 0 failed, 2 ignored (the slow export and the ERC triage)
#   sim 15 passed, 0 failed
#   check_simulation 15 passed, 0 failed
cargo test -p synth-registry          # 174 passed, 0 failed across 11 targets
cargo fmt --all -- --check            # clean
cargo clippy -p synth-registry -p synth-cli --all-targets -- -D warnings   # clean

synth sim $B/cm4_carrier.synth
PASS uvlo_on = 1.22616 V (min 1.2, max 1.26)
PASS uvlo_off = 1.13079 V (min 1.1, max 1.16)
```

`synth check $B/cm4_carrier.synth` runs the same testbench as its
`simulation` stage. That full check was not run here; `synth validate` now
finishes on the board (1 to 9 minutes, README Checks), so the stage is
reachable, but it is not part of this evidence.

## What the run covers

- `modelled`: `R_UV_T`, `R_UV_B` — the divider and nothing else.
- `ignored`: the other 182 parts. The regulators, ICs, connectors, crystals,
  transistors, fuse, switch, test points and mounting holes have no SPICE
  model; the remaining passives are outside the measured circuit.
- `measured`: `EN_5V`, the divider midpoint now wired to `U1.EN`.

The `EN_5V` net that joins `R_UV_T.p2`, `R_UV_B.p1` and `U1.EN` is in the
417 base (commit 52c508f2, regenerated in the committed `kicad/` project);
before that commit the divider was in the BOM but not in the netlist and
`U1.EN` was floating. SNVSB99C 8.3.2 (page 12) says the input must not be
allowed to float. This PR relies on that net and does not add it.
The committed `kicad/` project predates this PR's two source edits (the six
divider tolerances and the `U4.test` no-connect) and was not regenerated: the
route cannot be reproduced from this checkout (README, Routing history), so
the KiCad artifacts are historical by the same measure as before.

## Datasheet values and where they came from

Read from the TI PDFs, not from memory:

| Part | Document | Table, page | Value |
| ---- | -------- | ----------- | ----- |
| LMR33640 | SNVSB99C (revised November 2020) | 7.5 Electrical Characteristics, ENABLE, page 6 | `VEN-H` rising 1.2 / 1.231 / 1.26 V over TJ −40…+125 °C; `VEN-HYS` 100 mV typ |
| LMR33640 | SNVSB99C | 7.5, POWER GOOD (PG PIN), page 7 | `VPG` logic low output 0.2 V max at 50 µA, EN = 0 V, VIN = 2 V |
| LMR38010 | SNVSC73B (revised September 2023) | 7.5 Electrical Characteristics, ENABLE, page 5 | `VEN-H` 1.1 / 1.25 / 1.4 V; `VEN-L` 0.95 / 1.10 / 1.22 V over TJ −40…+150 °C |
| LMR38010 | SNVSC73B | 7.5, POWER GOOD, page 6 | `RPG` 140 Ω typ at VEN = 0 V, 92 Ω at VEN = 3.3 V; no PG low-level voltage is published |

The LMR33640 gives hysteresis instead of an absolute falling threshold, so
the turn-off window is derived: `VEN-H` min/max less `VEN-HYS` typ =
1.1 V … 1.16 V. The hysteresis has no min/max in the datasheet, so that band
is typical-value based.

Both parts carry a part-level `reviewed_by` from October 2026 that predates
these fields. The new EN/PG values are marked `UNREVIEWED (SYN-407)` in the
part files; the schema has no per-field review flag, so `registry qualify`
still treats the parts as reviewed. No sign-off field was set or changed.

## Findings

1. **The divider was not connected before the 417 update.** `EN_5V` is in
   the 417 base (commit 52c508f2); without it the EN pin floats and no UVLO
   exists. This PR does not add it, only simulates it.

2. **9.0 V is the typical-threshold turn-on, not a guaranteed one.** At
   9.0 V the midpoint is 1.226 V, between `VEN-H` typ 1.231 V and min 1.2 V,
   and 34 mV (2.8 %) below the 1.26 V maximum. A part at the maximum
   threshold does not start until 1.26 × 7.34 = 9.25 V, and with ±1 %
   resistors up to 9.41 V. Guaranteeing start-up at 9.0 V needs a divider
   ratio of at least 1.26/9.0 = 0.140, i.e. an 11 k bottom resistor instead
   of 10 k. The limits above are not widened to hide this; the README says
   what the run does and does not prove.

3. **The UVLO divider tolerance is undeclared.** The board can only take
   1.26 V at 9.0 V within about ±2.8 % of the nominal ratio, while a ±1 %
   pair already moves it by ±1.7 % and a ±5 % pair by ±8.9 %. The source
   carries no `tolerance` property on `R_UV_T`/`R_UV_B`. The feedback
   dividers now declare 1 % (this PR); their 5 V and 3.3 V stages clear
   `E-SYNTH-POWER-015` (417 has since removed the 1.8 V stage). The UVLO pair's missing tolerance
   is a data gap, not a widened limit.

4. **The PG/EN high-level check cannot be simulated today.** `PG_5V` and
   `PG_3V3` each have exactly one modelled connection, the 100 k pull-up
   (`R_PG`, `R_PG2`). The open-drain PG pin and the next regulator's EN pin
   belong to parts with no SPICE model, so `synth sim` stops with
   `E-SYNTH-SIM-008` ("a simulated net needs at least two [connections]")
   before ngspice starts. The CM4 test
   `known_gap_pg_release_level_has_one_simulated_connection` pins that
   behaviour, so a future engine change that accepts the net fails the test
   and the check can then be written. The arithmetic the level check would
   make is below.

5. **LMR38010 has no PG low-level voltage.** The datasheet specifies the flag
   as an on-resistance only, with no min/max. The registry field is
   `pg_rds_on_typ_ohm`; there is no `pg_vol_max_v` to compare against, so the
   PG-low arithmetic uses a typical value.

6. **Other dangling pins on the board, not fixed here.** Out of scope for
   this PR (the feed-forward capacitors were open at `p2` on the board this was
   written against; 417 fixed them), `D_PWR.anode` and `D_3V3.anode` (LED anodes),
   and `R_HDMI_SDA.p2` / `R_HDMI_SCL.p2` (DDC pull-ups connected at one end
   only). Each needs its own net fix and artifact regeneration.

## PG/EN arithmetic (datasheet comparison, not simulated)

`PG_5V` drives `U2.EN`; `PG_3V3` now only feeds a test point (417 removed `U3`). Writing `R` for the 100 k
pull-up, `V_rail` for the rail it pulls to. SNVSC73B 8.3.5 itself suggests a
100 kΩ pull-up to a suitable logic supply.

- **Released (high).** The only load is the LMR38010 EN leakage, 5.0 nA typ
  (SNVSC73B 7.5 ENABLE, page 5), so the drop is
  `100 kΩ × 5 nA = 0.5 mV`. `PG_5V` ≈ 4.9995 V and `PG_3V3` ≈ 3.2995 V,
  against `VEN-H` max 1.4 V: margins of 3.6 V and 1.9 V.
- **Pulled low, `PG_5V`.** LMR33640 `VPG` ≤ 0.2 V at a 50 µA sink
  (SNVSB99C 7.5, page 7). The pull-up asks for
  `(5.0 − 0.2) / 100 kΩ = 48 µA`, inside the 50 µA test current, so the
  flag holds ≤ 0.2 V. LMR38010 `VEN-L` min is 0.95 V (page 5): 0.75 V of
  margin, and a good `+5V` rail is not read as a fault.
- **Pulled low, `PG_3V3`.** LMR38010 `RPG` 140 Ω typ at VEN = 0 V (page 6).
  Solving `I = (3.3 − 140 Ω·I)/100 kΩ` gives `I = 33 µA` and
  `VOL = 4.6 mV`, far below `VEN-L` min 0.95 V and far below the 5 mA DC
  pin limit (SNVSC73B 8.3.5).

## What this does not prove

- No regulator behaviour, loop response, load transient or efficiency. The
  regulators are ignored parts, not models.
- No sequencing timing: the CM4 1 ms / 10 ms / 1 s order and the LMR33640
  soft-start 4 ms typ are not simulated.
- No PG/EN levels: `PG_5V` and `PG_3V3` are not simulated (finding 4). The
  arithmetic above is a datasheet comparison, not a measurement.
- No tolerances: the run uses nominal `value` fields and nominal datasheet
  thresholds, so it checks the divider ratio against the threshold window,
  not the worst case.
- No board: the deck is two resistors and a source. It drives `VIN_PROT`
  directly; on the board `Q1` sits between the 12 V input and `VIN_PROT` and
  drops about 3.3 V at the 2.6 A ceiling, so the buck input is near 8.7 V and
  the divider sits below its 9.0 V turn-on. The run proves the divider ratio,
  not that the board starts from 12 V.
