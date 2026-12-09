# PCB best-practices corpus — W-SYNTH-DRC-029 and W-SYNTH-DRC-030

Run on `noissue-best-practices-registry` after the review fixes, over every
committed routed `.kicad_pcb` under `qualification/` and `examples/` that is
paired with a `.synth` source. The board is lowered from its source with the
repository registry, read back with `synth_drc::pcb_read::PcbBoard`, and
checked with `check_plane_split` and `check_thermal_reliefs`.

The two runs are the same harness and the same boards; only `MIN_GAP_NM` in
`plane_split.rs` differs: 150 000 nm (the commit under review) and 300 000 nm
(this branch). `examples/rp2350/rp2350_devboard_freerouting_clean.kicad_pcb` has
no `.synth` source and is skipped.

## Per-board counts

`old` is `MIN_GAP_NM = 150_000`; `new` is 300 000.

| Board | Cu layers | 029 old | 029 new | 030 old | 030 new | Skip note |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| `qualification/class-a/i2c-sensor-node/export/i2c_sensor_node.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | none (no checked signal on copper) |
| `qualification/class-a/i2c-sensor-node/export/i2c_sensor_node.synth.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | none |
| `qualification/class-a/protected-power-entry/export/protected_power_entry.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | F.Cu and B.Cu: no plane layer beside it |
| `qualification/class-a/protected-power-entry/export/protected_power_entry.synth.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | none |
| `qualification/class-b/buck/kicad/buck.kicad_pcb` | 4 | 0 | 0 | 0 | 0 | none |
| `qualification/class-b/rtd-afe/kicad/rtd_afe.kicad_pcb` | 4 | 3 | 0 | 0 | 0 | none |
| `qualification/class-b/usb-uart/kicad/usb_uart.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | F.Cu and B.Cu: no plane layer beside it |
| `qualification/class-c/ice40-bga-node/kicad/ice40_bga_node.kicad_pcb` | 6 | 1 | 1 | 0 | 0 | none |
| `qualification/class-c/ice40-hdmi-node/kicad/ice40_hdmi_node.kicad_pcb` | 6 | 7 | 5 | 0 | 0 | none |
| `qualification/class-c/ice40-sdram-node/kicad/ice40_sdram_node.kicad_pcb` | 6 | 17 | 16 | 0 | 0 | none |
| `qualification/class-d/cm4-carrier/kicad/cm4_carrier.kicad_pcb` | 6 | 204 | 200 | 0 | 0 | none |
| `qualification/class-d/din-io/kicad/din_io.kicad_pcb` | 4 | 45 | 42 | 0 | 0 | none |
| `qualification/class-d/estop-negative/kicad/estop_baseline.kicad_pcb` | 2 | 0 | 0 | 0 | 0 | F.Cu and B.Cu: no plane layer beside it |
| **total** | | **277** | **264** | **0** | **0** | |

The reviewer's baseline for 029 was 204 / 45 / 17 / 7 / 3 / 1 and 0 everywhere
else; rerunning the old threshold reproduces it exactly. No committed board has
an unfilled reference pour, so the "not measured" warning did not fire on the
corpus.

## The raised threshold

At 150 000 nm the 029 findings included 13 runs shorter than 0.30 mm. The six
the review identified are:

| Board | Net | Layer | Run | Nearest feature (centre distance) |
| --- | --- | --- | ---: | --- |
| `rtd-afe` | `ADC_DRDY` | F.Cu | 0.18 mm | 0.6 mm via, 0.371 mm from the run |
| `rtd-afe` | `ADC_RESET_N` | F.Cu | 0.17 mm | 0.6 mm via, 0.379 mm |
| `rtd-afe` | `SPI_MOSI` | F.Cu | 0.15 mm | 0.6 mm via, 0.384 mm |
| `ice40-hdmi-node` | `CK_P_SRC` | F.Cu | 0.18 mm | 0.46 mm via, 0.352 mm |
| `ice40-hdmi-node` | `D0_P_SRC` | F.Cu | 0.18 mm | 0.46 mm via, 0.352 mm |
| `din-io` | `DI2_IN` | F.Cu | 0.17 mm | 1.7 mm pad, 0.975 mm |

All 13 runs below 0.30 mm are within 0.3 mm of a via or pad edge, or over the
trace's own pad: they are the pour's clearance around that feature, not a split
across the trace. The other seven are `DO1_SW` 0.20, `DO2_SW` 0.20 and
`HDMI_SCL_MCU` 0.20, `USB_ON2` 0.25, `SD_RAS` 0.28, `LED_3V3_A` 0.28 and
`HUB_CRFILT` 0.29 mm. The shortest 029 run the new threshold keeps is 0.30 mm;
no run of 0.30 mm or longer was lost.

The 13 are now quiet:

- `rtd-afe`: 3 → 0
- `ice40-hdmi-node`: 7 → 5
- `ice40-sdram-node`: 17 → 16
- `cm4-carrier`: 204 → 200
- `din-io`: 45 → 42

## W-SYNTH-DRC-030

030 is 0 on every committed routed board, and 030 rule 1 was exercised only by
unit tests until this branch. No paired `.synth` under `qualification/` or
`examples/` declares a balun, LNA, RF switch, RF filter, antenna or antenna
matching network.

The committed fixture `crates/synth-drc/tests/fixtures/pcb-best-practices/`
holds a balun and an MCU with the same 0.8 × 0.5 mm ground pad, on the same net
and the same relief pour. `tests/rf_relief_fixture.rs` asserts exactly one
finding, for `BAL1`; the MCU pad with identical geometry is quiet. That is the
rule-1 evidence the corpus cannot provide.

Rule 2 (MF-10, the large exposed pad note) did not fire on any corpus board;
`notes30` is 0 everywhere.

## Reproduce

The harness is a scratch crate outside the repository; it is not committed. It
does this for each board:

1. find the `.synth` with the board's stem in the board's directory or two
   levels up (`foo.synth.kicad_pcb` strips `.synth` first);
2. `synth_parser::parse` → `synth_ir::lower` with
   `registry/parts` → `Board`;
3. `PcbBoard::parse` the routed board;
4. call `synth_drc::plane_split::check_plane_split` and
   `synth_drc::thermal_relief::check_thermal_reliefs`;
5. print the board, its `layers`, and the violation and note counts.

For the `old` column, set `MIN_GAP_NM` back to `150_000` and rebuild; the
findings are otherwise byte-identical, which is how the removed-run list above
was diffed.

## W-SYNTH-DRC-029 performance on cm4-carrier

Release build, the same harness alternating the two binaries over four runs
each. `before` has no polygon bounding-box prefilter in
`ReferenceLayer::covers`; `after` has it. Times are `check_plane_split` alone,
as the harness reports it.

| Run | Before | After |
| --- | ---: | ---: |
| 1 | 5.03 s | 3.89 s |
| 2 | 5.57 s | 4.31 s |
| 3 | 5.56 s | 4.44 s |
| 4 | 5.51 s | 4.15 s |
| range | 5.03–5.57 s | 3.89–4.44 s |

Every `after` run was faster than the `before` run it followed, but the spread
across four runs is wide: this is the range measured, not a settled median.

The `029:` and `030:` finding lines of the two corpus runs diff empty (264
lines): the prefilter changes the cost, not the coverage.
