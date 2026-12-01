# DIN-rail 24 V industrial I/O module (Class D, case 3)

A 90 x 36 mm DIN-rail module with an STM32G030K8, 8 x 24 V digital inputs,
4 x 24 V high-side outputs, 2 x 4-20 mA inputs, RS-485, SWD/UART service and
status LEDs. It has four copper layers and uses both sides of the board.

It answers #409 under #41: an industrial I/O board whose deliverable is mostly
evidence — derating, thermal budget, enclosure constraints and sourcing —
rather than a compute or motor design. The board carries no firmware and was
not built or measured.

**Status: engineering draft.** The source validates with zero errors, but the
autoroute is not complete. `synth check` returns `NOT_READY`: FastRoute
connects 40 nets and leaves 28 open, and KiCadRoutingTools timed out at
1200 s. No DRC, Gerber, DFM or fabrication result exists for a complete route.
Do not fabricate this revision.

The prompt to reproduce the board is in [`PROMPT.md`](PROMPT.md).

## The board

### Parts

| Group | Parts |
| --- | --- |
| 24 V entry | `J1` JST B2B-XH-A 2-pin, `F1` MF-MSMF110/33X 1.1 A PTC, `D1` SS36 reverse block, `D2` SMBJ30A clamp, `C1` 47 uF/50 V, `C2` 10 uF/50 V, `C3` 220 nF/50 V |
| 5 V buck | `U1` LMR38010, `R_UV_T` 1.37M / `R_UV_B` 100k enable divider, `R_RT` 33k, `L1` 10 uH, `C4` 100 nF boot, `C5`/`C6` 22 uF/25 V, `R_FB_T` 100k / `R_FB_B` 24.9k feedback, `C_FB` 100 pF, `R_PG` 100k |
| 3.3 V | `U2` LP5907-3.3, `C7`/`C8` 2.2 uF |
| MCU | `U3` STM32G030K8 LQFP-32, `C9` 100 nF, `C10` 1 uF, `R_RST` 10k, `C_RST` 100 nF, `SW1` reset |
| Digital inputs | `J2` 1x8 field header, `J3` field ground, 8 x (`R_DI*_A` 20k, `R_DI*_B` 6.8k, `R_DI*_S` 1k, `C_DI*` 100 nF, `D_DI*` BZT52C3V3) |
| Digital outputs | `J4` 1x4 field header, 4 x (`Q_DO*_P` DMP3098L, `Q_DO*_N` 2N3904, `R_DO*_B` 10k, `R_DO*_PU` 100k, `D_DO*_Z` 12 V zener, `F_DO*` 1.1 A PTC, `D_DO*_FLY` SS36) |
| Analog inputs | `J6` 1x4 field header, `U4` MCP6022, 2 x (`R_AI*_S` 250 ohm 0.1 %, `R_AI*_F` 1k, `C_AI*_F` 100 nF, `R_AI*_D1`/`D2` 10k divider, `C_AI*_D` 100 nF), `C_U4` 100 nF |
| RS-485 | `U5` THVD1450D, `C11` 100 nF, `R_TERM` 120 ohm, `J7` A/B/GND, `J10` termination jumper, `D_RS` TVS array |
| Service | `J8` UART 1x3, `J9` SWD 1x5, `D_PWR`/`D_RUN` LEDs with 1k resistors |
| Test points | `TP1`..`TP6` on the **bottom side**, along the bottom edge |
| Mechanical | `H1`/`H2` M2.5 mounting holes |

The high-side outputs have **no per-channel current-sense or diagnostic
output**. The 4-20 mA inputs are not isolated and the 250 ohm shunt is on the
field side.

### Layout

| Item | Value |
| --- | --- |
| Outline | 90 x 36 mm, four copper layers, `jlcpcb` profile |
| Parts in the BOM | 134 lines |
| Parts placed in the CPL | 134 |
| Placement | double-sided: 41 parts on top, 93 on the bottom |
| Field headers | pin rows 2.5 mm from the board edge: `J2` left, `J4`/`J7` right, `J6`/`J8`/`J9`/`J10` bottom |
| Silkscreen | every non-IC reference label is hidden; only `U1`..`U5` are printed |
| Through-hole keepout | each header and mounting hole reserves its courtyard on **both** sides, so no bottom part sits under one; the placer reports the top-under-bottom direction too |
| Nets | 70 declared nets; 40 connected and 28 open in the current route |
| Routing | `NOT_READY`; FastRoute 40 connected / 28 open; KRT timed out at 1200 s |
| Board file | `kicad/din_io.kicad_pcb` is the un-routed baseline, not a released route |
| Fab package | `fab/bom.csv` and `fab/cpl.csv` only. No Gerbers or drill files: the route is incomplete |
| 3D model | `models/din_io.step`, exported with `kicad-cli pcb export step` |
| Schematic | `images/schematic.pdf`, one vector page per sheet |
| Images | `images/top.png`, `images/bottom.png`, `images/angled.png`, rendered from the un-routed board |
| Test points | `TP1`..`TP6` are on the bottom layer, not the top |

The placement sidecar puts the field connectors, ICs, MOSFETs and LEDs on top
and the passives, PTCs, flybacks, small diodes and all test points on the
bottom. This board therefore needs double-sided assembly and a two-side CPL.
The header pin rows sit about 2.5 mm from their board edge. All non-IC
reference labels are hidden from the silkscreen, so the board reads as
functional blocks rather than a refdes grid. Through-hole parts reserve
their courtyard on both sides; the bottom placement keeps out of those
keepouts. The placer flags both directions of that rule
(`a_bottom_part_under_a_through_hole_connector_is_reported` and
`a_top_part_over_a_bottom_through_hole_connector_is_reported`).
The bottom-side support depends on #544.

### Checks

| Check | Result | Notes |
| --- | --- | --- |
| `synth validate` | pass, 0 errors | warnings only: decoupling separation and schematic style |
| `synth check --router fastroute --json` | `NOT_READY` | source pass; drc fail; 40 connected, 28 open |
| KiCadRoutingTools | timeout | did not finish within 1200 s |
| KiCad PCB DRC | not run | no complete route to check |
| KiCad schematic ERC | not run | needs a final export and dispositions |
| Fabrication / DFM | not run | no complete route, Gerbers or drill files |
| `cargo test -p synth-cli --test din_io_board` | pass | source validates and declares 8 DI / 4 DO / 2 AI |

Open nets include `+3V3`, `AI1_BUF`, `DI1_IN`..`DI8_NODE`, `DO1_SW`,
`DO1_OUT`, `DO2_SW`, `DO2_OUT`, `DO3_SW`, `FB_5V`, `NRST`, `PG_5V`,
`RS485_B`, `RS485_DE`, `RT_5V`, `SWCLK`, `SWDIO` and `UART_RX`.

### Design figures

| Area | Item | Value | Basis |
| --- | --- | --- | --- |
| Power | V24 input | 24 V nominal, 33 V PTC, SMBJ30A clamp | registry parts |
| Power | V5 buck | 5.0 V at up to 1 A | LMR38010 registry part, calculated divider |
| Power | +3V3 | 3.3 V at up to 250 mA | LP5907 registry part |
| Power | Output bank | 4 x 0.5 A intended, shared 1.1 A input PTC | **finding: four outputs at full load would trip the input PTC** |
| Derating | 24 V capacitors | 50 V rated, ratio 0.48 | manual, not tool-verified |
| Derating | 20k input resistors | 45 mW at 30 V against 100 mW, ratio 0.45 | calculated, not measured |
| Derating | DMP3098L | 24 V / 30 V and 0.5 A / 3.8 A | registry operating conditions |
| Thermal | LMR38010 | about 0.27 W, about 11 C rise at 40 C/W | estimate, no test |
| Thermal | LP5907 | about 0.17 W, about 40 C rise at 240 C/W | estimate, no test |
| Mechanical | Mounting | 2 x M2.5 NPTH | `mounting_hole_m2_5` |
| Mechanical | Enclosure | none selected | latch keepouts and 14 mm height are requirements, not measurements |

The derating and thermal tables are manual estimates. They are not a
qualification sign-off and no enclosure temperature is known.

### Sourcing

| Item | Status | Notes |
| --- | --- | --- |
| `U1` LMR38010 | registry identity | LMR38010SDDAR; no alternate recorded |
| `U2` LP5907 | registry identity | LP5907MFX-3.3; no alternate recorded |
| `U3` STM32G030K8 | registry identity | STM32G030K8T6; no alternate recorded |
| `U4` MCP6022 | registry identity | MCP6022-I/P; no alternate recorded |
| `U5` THVD1450D | registry identity | THVD1450D; no alternate recorded |
| `Q_DO*_P` DMP3098L | authored part | DMP3098L-7, LCSC C150492, datasheet in the registry; `reviewed_by` empty |
| PTCs | registry identity | MF-MSMF110/33X, 33 V max; the 16 V variants are not interchangeable |
| Headers | generic | no second source recorded per line |
| Live stock/lifecycle | not run | no distributor query was made |

Every non-passive line without an alternate is an open sourcing finding.

## Not verified by Synth

| Area | What is not verified |
| --- | --- |
| Routing | The current route is incomplete; no copper claim is made. |
| DRC/ERC | Not run on a complete route; ERC findings are not dispositioned. |
| Isolation | The digital and analog inputs are not isolated. No creepage/clearance analysis beyond DRC. |
| Surge/EMC | No IEC 61000-4 burst/surge test or EMC review. |
| Thermal | Estimates only; no thermal test or simulation. |
| Derating | Manual table; not tool-verified. |
| Enclosure | No DIN-rail enclosure selected; latch keepouts and the 14 mm height limit are unmeasured. |
| Output diagnostics | No per-channel current-sense or fault output. |
| Analog accuracy | The 250 ohm shunt, divider tolerance and ADC calibration were not measured. |
| Firmware/bring-up | No firmware, bring-up or functional test was run. |
| Fabrication | No Gerbers, drill files, DFM result, assembly or hardware test. |
| Independent review | No independent SI/PI, thermal, EMC or functional-safety sign-off. |
