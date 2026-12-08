# Multi-rail compute node with USB-C and a 5 to 12 V input (Class C, not a case-4 pass)

An STM32F103C8 microcontroller with a 128 Mbit SPI flash and a USB-C receptacle, on a four-layer board of 47.0 x 47.0 mm. It is powered from a 5 to 12 V DC header or from USB VBUS. A 4 A buck converter, three linear rails, a load switch that sequences them and an expansion header complete the board.

It answers #331 under #40: a board whose thermal paths, assembly access and DFM limits are declared and visible in the exported output, made by an agent driving `synth mcp`. It does not claim a case-4 pass. The items in "Not verified by Synth" are open.

The prompt to reproduce the board is in [`PROMPT.md`](PROMPT.md), written from the finished board. The prompts the agent ran are in the history at `72b6f250`.

## The board

### Parts

| Group                | Parts                                                                                                                                                                                                                                                                                                                                                                                      |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| DC input (5 to 12 V) | `J2` 1x2 header; `F1` Bourns MF-MSMF110/33X (1.1 A hold, 33 V); `D1` Littelfuse SMAJ15A TVS; `D2` Vishay SS36 Schottky reverse-blocking diode (60 V, 0.75 V at 3 A)                                                                                                                                                                                                                       |
| USB input            | `J1` Korean Hroparts TYPE-C-31-M-12 receptacle, flush on the left edge, 5 V only (D+ and D- go to the MCU); `R11` and `R12` 5.1 k CC pull-downs; `F2` Bourns MF-MSMF110/16-2; `D3` Nexperia PTVS6V0S1UR; `D4` Vishay SS36 Schottky ORs VBUS into the buck input (60 V, 3 A, 0.75 V at 3 A); `D5` TI TPD4E05U06DQAR (0.5 pF typical per channel) on D+ and D-; `D11` and `D12` the same part on CC1 and CC2; `C30` |
| Buck 3.6 V           | `U1` Texas Instruments LMR33640ADDA (3.8 to 36 V in, 4 A, internal compensation, EN tied to VIN); `L1` Bourns SRN6045TA-6R8M 6.8 uH (Isat 5.7 A, Idc 3.6 A); input `C1`, `C2` 10 uF 25 V and `C3` 220 nF; output `C4`, `C5` 22 uF 25 V; `C6` 100 nF bootstrap; `C7` 1 uF VCC bypass; feedback divider `R2` 10 k and `R3` 3.83 k; `R1` pulls PG up                                          |
| 3.3 V rail           | `U2` TI LP5907MFX-3.3 (3.3 V, 250 mA) with `C8`, `C9`                                                                                                                                                                                                                                                                                                                                      |
| Load switch          | `U5` TI TPS22918DBVR (53 mohm at 3.3 V) with `C12`, `C13` (1 nF, rise time) and `C14`; enable delay `R16` 100 k and `C17` 100 nF                                                                                                                                                                                                                                                           |
| 1.8 V rail           | `U3` Diodes AP2112K-1.8 (600 mA, no minimum load) behind the switch, with `C10`, `C11`                                                                                                                                                                                                                                                                                                     |
| 1.2 V rail           | `U4` TI TLV70012DDCR (1.2 V, 200 mA, DDC package) enabled by the 1.8 V rail, with `C15`, `C16`                                                                                                                                                                                                                                                                                             |
| Compute core         | `U6` STMicroelectronics STM32F103C8T6 (LQFP-48) with decoupling `C20` to `C25`; `Y1` JYJE 3TJ480000FYLBC 8 MHz crystal with `C26`, `C27` 10 pF; reset `R9`, `C28`, `SW1`; `R10` pulls BOOT0 low; `R13` 1.5 k USB D+ pull-up; `J3` 1x5 SWD header                                                                                                                                           |
| Memory               | `U7` Winbond W25Q128JVSIQ, SOIC-8 208 mil, on SPI1 (`PA4` to `PA7`) with `C29`, `R14`, `R15`                                                                                                                                                                                                                                                                                               |
| Indicators           | `D7` red (3.6 V), `D8` yellow-green (574 nm, 3.3 V, LITEON LTST-C190KGKT), `D9` and `D10` yellow user LEDs, with `R5` to `R8`                                                                                                                                                                                                                                                                                                   |
| Expansion            | `J4` Harwin M20-9990846 1x8 header: 3.6 V gated, 3.3 V, 1.8 V, 1.2 V, two GPIOs, two grounds                                                                                                                                                                                                                                                                                               |
| Fabrication features | Test points `TP1` to `TP9`, all on the bottom side of the board; two M2.5 mounting holes (2.7 mm clearance holes, `mounting_hole_m2_5_clearance`) at opposite corners; three top-side fiducials `FID1` to `FID3` |

### Layout

| Item                    | Value                                                                                                                                                                         |
| ----------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Outline                 | 47.0 x 47.0 mm, declared in the source (`outline 47mm x 47mm`); every part except the test points is on the top |
| Copper layers           | 4                                                                                                                                                                             |
| Stackup                 | 1.59 mm total (board file); `manufacturer "jlc-filled-via"` with `requires via_in_pad` (resin-filled, capped vias, needed only for the exposed pad of `U1`); JLCPCB 7628 stack, 1.065 mm core |
| Parts in the BOM        | 89 lines: 75 parts and 14 board features (test points, mounting holes and fiducials) |
| Parts placed in the CPL | 77: 74 parts and the three fiducials |
| Nets                    | 44, all routed                                                                                                                                                                |
| Track segments          | 520 |
| Vias                    | 137: 135 of 0.46/0.2 mm and 2 of 0.6/0.3 mm |
| Track length            | 1201.4 mm |
| Zones and planes        | `GND` poured on all four layers; the rails are tracks, not planes; `hot_buck` keepout rule area on `U1`; screw-head keepout zones on `H1` and `H2`                            |
| Fab package             | `fab/gerbers.zip` (16 files), `fab/bom.csv`, `fab/cpl.csv`, `fab/FAB_NOTES.txt` (U1 pad via fill, consigned `F1`); every file is in `SHA256SUMS`                                                                                     |
| 3D models               | Every part that KiCad's 3D library has a model for uses that model, through `${KICAD10_3DMODEL_DIR}`. `models/` holds the two STEP files the library lacks (`Fuse_1812_4532Metric.step`, a simplified body, and the HRO `USB_C_Receptacle_HRO_TYPE-C-31-M-12.step`) and the board model `multirail_compute_node.step`. The board file reaches them by `${KIPRJMOD}/../models/`. The USB-C STEP is the supplied HRO TYPE-C-31-M-12 model with its placement edited: its front face is flush with the board edge and its body sits on the board (the 1.605 mm height offset was removed), so the four shield legs go 1.0 mm into their holes. |
| Schematic               | `images/schematic.pdf`: vector pages, one per sheet, plotted by `kicad-cli sch export pdf`. |

### Checks

| Check                              | Result                               | Notes                                                                                                 |
| ---------------------------------- | ------------------------------------ | ----------------------------------------------------------------------------------------------------- |
| KiCad DRC (10.0.8, --refill-zones) | 0 errors, 7 warnings, 0 unconnected  | 3 `lib_footprint_mismatch` and 4 `silk_over_copper` |
| KiCad ERC (10.0.8)                 | 0 errors, 2 warnings, 0 unconnected | 2 `lib_symbol_mismatch` (`TPD4E05U06DQA`, `AP2112K-1.8`) |
| KiCad schematic parity (10.0.8, --schematic-parity --refill-zones) | 0 errors, 39 warnings | All 39 are `net_conflict` on pads that the board leaves without a net while the schematic names them `unconnected-(...)`: the unused pins of `U6` (20), `J1` (10), `D5` (6: ch3, ch4 and NC pins 6, 7, 9, 10) and `U2`, `U3`, `U4` (1 each). The schematic and the board come from the same build. |
| Gerbers                            | Plotted from refilled zones          | Plotted by `kicad-cli` from the refilled zones of the committed board, after the reference labels were hidden |
| Silkscreen reference labels        | Hidden except `U1` to `U7`, `J1` to `J4`, `SW1` and `Y1` | The other labels are hidden in the board file (`hide yes`), as in the DIN-rail board |
| Courtyard fill                     | 50.9 % on the top | Courtyard bounding boxes of the 77 top parts (1125 mm2) over the 47 x 47 mm board; 54.1 % if the two mounting-hole keepout courtyards (70 mm2) are counted. Synth's own fill metric was not re-run |
| Synth build                        | `main` `26331a6e` (built with `cargo build --release --target x86_64-unknown-linux-musl -p synth-cli`) | Board, Gerbers, fab files and schematic: `synth export-kicad --router kicad-routing-tools --kicad-routing-tools-repo <KiCadRoutingTools v0.24.2, ebc832a> --gerbers --drill --step --pnp --allow-unverified-parts --user-registry reproduce/user-registry` in `ghcr.io/absmach/synth-kicad-renderer:m2a-fix`, with a hand-written placement sidecar that pins every part. `reproduce/user-registry/` holds `tps22918_qod_sot23_6`, the TPS22918 without the stand-in KiCad symbol whose `QOD` pin ERC rejects when tied to `VOUT` (the registry already has `tps22918_sot23_6` for the same part number); a schematic-only export from it matches the committed schematic byte for byte. The `--allow-unverified-parts` flag was passed but is not needed for this board: the export log lists no part without a reviewer. The step that rewrites the model paths, hides reference labels and renders the images is a local script, not Synth. |
| `synth validate`                   | 0 errors, 40 warnings                | 17 are schematic-layout findings: 9 `E-SYNTH-SCHEM-003`, 7 `E-SYNTH-SCHEM-001`, 1 `E-SYNTH-SCHEM-004` |
| Schematic-layout findings          | Accepted as a group                  | They concern the drawing of the generated schematic, not the netlist or the board                     |
| `synth validate` warning count     | Varies                               | The count changes with the Synth version                                                              |

### Layout distances

Distances are pad centre to pad centre on the board file, by net for tracks. "Floor" is the closest position at which the part's courtyard does not overlap the courtyard of the IC it serves, ignoring every other part; `reproduce/layout/mindist.py` computes it from the footprints in the board file (rotations 0, 90, 180 and 270, 0.05 mm steps) and `reproduce/layout/limits.py` prints the table. KiCad rejects overlapping courtyards in the release check, so no part can be closer than its floor. A part above its floor is held back by a neighbour, a connector or the outline.

| Part to pin                               | Measured | Floor   | Before the review fixes |
| ----------------------------------------- | -------- | ------- | ----------------------- |
| `C3` 220 nF to `U1` VIN                   | 2.24 mm  | 1.78 mm | 7.05 mm                 |
| `C6` bootstrap to `U1` BOOT               | 2.30 mm  | 1.78 mm | 9.3 mm                  |
| `C20` to `U6` VDD                         | 1.99 mm  | 1.71 mm | not stated              |
| `C21` to `U6` VDD                         | 2.07 mm  | 1.71 mm | 2.19 mm                 |
| `C22` to `U6` VDD                         | 2.61 mm  | 1.71 mm | 5.45 and 6.82 mm        |
| `C23` to `U6` VDD                         | 2.81 mm  | 1.71 mm | 4.12 and 7.00 mm        |
| `C28` NRST filter to `U6` NRST            | 2.00 mm  | 1.73 mm | 16.3 mm                 |
| `D5` USB ESD to `J1` D+                   | 4.52 mm  | 1.75 mm | 8.25 mm                 |
| `D5` USB ESD to `J1` D-                   | 3.89 mm  | 1.77 mm | 6.72 mm                 |
| `C8` to `U2` input                        | 2.21 mm  | 1.48 mm | 17.4 mm                 |
| `C9` to `U2` output                       | 2.24 mm  | 1.48 mm | 17.3 mm                 |
| `C10` to `U3` input                       | 1.82 mm  | 1.50 mm | 10.1 mm                 |
| `C11` to `U3` output                      | 2.05 mm  | 1.50 mm | 10.7 mm                 |
| `C12` to `U5` input                       | 4.69 mm  | 1.48 mm | about 28 mm             |
| `C13` to `U5` CT                          | 1.88 mm  | 1.48 mm | 12 mm                   |
| `C14` to `U5` output                      | 3.34 mm  | 1.48 mm | 23.4 mm                 |
| `C17` to `U5` ON                          | 2.26 mm  | 1.48 mm | about 29 mm             |
| `C15` to `U4` output                      | 1.98 mm  | 1.48 mm | not measured            |
| `C16` to `U4` input                       | 2.00 mm  | 1.48 mm | not measured            |
| `C29` flash cap to `U7` VCC               | 2.23 mm  | 1.73 mm | 8.8 mm                  |
| `C30` VBUS cap to `J1` VBUS               | 2.34 mm  | 2.00 mm | 9.8 mm                  |

Other measured values:

| Item                                  | Value                                                                         |
| ------------------------------------- | ----------------------------------------------------------------------------- |
| `C3` to `U1` PGND pin                 | 3.9 mm (7.1 mm)                                                                |
| `R2` / `R3` to `U1` FB                | 2.1 mm / 3.8 mm (9.7 / 6.5 mm); FB track 4.4 mm on `F.Cu`, no vias               |
| Non-GND copper on `In1.Cu`            | 0 mm (217 mm); `PWR`, `PWR_LOW` and `SIG_SLOW` exclude `In1.Cu`                  |
| `XIN` / `XOUT` tracks                 | 8.4 mm / 8.6 mm (24.5 / 12.9 mm): matched within 0.2 mm, not under 6 mm         |
| `NRST` net                            | 47.9 mm on `F.Cu`, `B.Cu` and `In2.Cu`                                        |
| USB D+ / D-                           | 39.7 mm / 35.5 mm, all on 0.2 mm tracks                                        |
| `D3` VBUS TVS to `J1` VBUS            | 4.4 mm (17 mm); `C30` sits between them                                       |
| `U4` to `U3`                          | 20 mm: the `near` hint is not met because no free spot for `U4` and its two capacitors exists closer |

The floors are small compared with what the reviewers asked for (1 to 2 mm): an 0603 capacitor next to a small IC cannot get closer than about 1.5 mm without overlapping the courtyard, so the 1.5 mm and 2 mm targets are met only by the parts at their floor. `C12` (4.7 mm) and `C14` (3.3 mm) are the parts furthest above their floor: the placement search, which may move up to two small neighbours, found no closer spot that left every capacitor of `U5` legal. `C3` is 0.46 mm above its floor.

### Limits that remain, with the facts

| Item | Fact |
| ---- | ---- |
| 3 mm component-to-edge setback | Not in `PROMPT.md` and not in the text of #331 (no "3 mm" in either). Measured on the board file: 20 courtyards are closer than 3 mm to the outline (`J1` 0.05, `J3` 0.73, `R6` 0.87, `R11` 0.89, `H2` 1.05, `C2` 1.15, `J4` 1.23, `U3` 1.30, `R15` 1.44, `R14` 1.46, `D8` 1.60, `R8` 1.69, `R12` 1.94, `R16` 2.07, `L1` 2.25, `D9` 2.56, `F1` 2.72, `J2` 2.73, `F2` 2.96, `C11` 2.97 mm); a 3 mm margin on all four sides leaves a 41 x 41 mm area for 77 courtyards (1125 mm2), which is 67 % fill against 51 % now, so it needs a larger board. |
| Thermal vias and keepout in the Synth source | Synth has no thermal-via statement: the parser has no such keyword, so the 12 vias of `U1` are `[[vias]]` entries of the placement sidecar. `qualification/class-b/buck` does the same (six vias in its sidecar, its README line "Six thermal vias, where TI asks for at least 4 x 3"). The `hot_buck` keepout is declared in the source and exported as a rule area. |
| Reviewer of registry parts | Every registry part of this design names a reviewer (the export log has no unverified-part warning); `tps2553` is not used here. |
| JLCPCB DFM and BOM-matching run | The JLCPCB check is a web tool and was not run, so the package is not claimed manufacturable. Open from Synth's DFM advisories: USB-C mask slivers of 0.100 mm and 1.39 to 1.43 mm shield gaps to `F2` and `D3`, at or below JLC rules; `F1` has no LCSC listing and stays a consigned part; Synth's own DFM check ran and its counts are in the Checks section. |
| Independent PCB expert sign-off (#40) | Needs a person; none is recorded. |
| `F1` is consigned | Bourns MF-MSMF110/33X (the `-2` suffix is tape and reel). The Bourns datasheet (mfmsmf.pdf) gives 33 V, 1.1 A hold, 2.2 A trip, 0.06 to 0.20 ohm and the 1812 (4532 mm) body. LCSC has no listing for it, so JLCPCB cannot assemble `F1` from stock: you consign it. A stocked option is Littelfuse 1812L110/33MR (LCSC C142747: 33 V, 1.1 A hold, 1.95 A trip) but it is not in the registry. |
| Packaging step | The step that rewrites the model paths, hides labels and renders the images is a local script. The layout scripts (`mindist.py`, `limits.py`, `optplace.py`) are in `reproduce/layout/`. |

### Design figures

| Area             | Item                     | Value                                                                                                                                                                | Basis                                                                              |
| ---------------- | ------------------------ | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| Protection       | `D1` standoff            | 15 V, above the 12.6 V maximum input (12 V +5 %)                                                                                                                     | Littelfuse SMAJ15A datasheet; calculated                                           |
| Protection       | `D1` clamp               | 24.4 V at 16.4 A, below the 36 V input maximum of `U1`                                                                                                               | Littelfuse SMAJ15A and TI LMR33640 datasheets                                      |
| Protection       | `D3` standoff            | 6.0 V, above the 5.25 V maximum VBUS                                                                                                                                 | Nexperia PTVS6V0S1UR datasheet                                                     |
| Power            | Buck output voltage      | 1.0 V x (1 + 10 / 3.83) = 3.611 V                                                                                                                                    | Calculated; 1.0 V feedback reference from the TI LMR33640 datasheet                |
| Power            | Inductor ripple          | (12 - 3.611) x (3.611 / 12) / (6.8 uH x 400 kHz) = 0.93 A at 12 V in, 400 kHz                                                                                        | Calculated                                                                         |
| Power            | Load switch enable delay | `R16` 100 k x `C17` 100 nF = 10 ms                                                                                                                                   | Calculated                                                                         |
| Power            | Rail sequence            | 3.3 V first; then the switch passes 3.6 V to the 1.8 V regulator; then 1.8 V enables the 1.2 V regulator                                                             | Netlist in the .synth source                                                       |
| Power            | Sequenced rail loads     | The 1.8 V and 1.2 V rails feed only `J4` and test points; the STM32F103C8 runs from 3.3 V alone, so the sequencing protects no device on this board                  | Netlist in the .synth source                                                       |
| Power            | USB-only input to `U1`   | At 4.75 V VBUS and 1.0 A, `F2` (0.21 ohm) drops 0.21 V and `D4` (SS36) drops at most 0.75 V (its datasheet figure at 3 A), so `U1` sees at least 3.79 V                                                                    | Calculated                                                                         |
| Power            | USB-only buck margin     | `U1` needs 3.76 V for a 3.611 V output (150 mV dropout at 1 A); margin 0.33 V                                                                                        | TI LMR33640 datasheet; calculated                                                  |
| Power            | USB-only LDO margin      | The LP5907 needs 3.55 V at 250 mA (250 mV dropout); the 3V6 buck output is 1.0 V x (1 + 10 k / 3.83 k) with VREF +/-1 % and 1 % resistors, so 3.52 to 3.70 V worst case. Margin is 61 mV nominal and -30 mV at the low end: at the full 250 mA the 3.3 V rail can drop out. At the board load of about 50 mA it holds. Treat 250 mA on `J4` as not guaranteed. | TI LP5907 datasheet; calculated                                                    |
| Power            | Power good               | `PG_3V6` goes to `PA0` of `U6`, pulled up by `R1` 10 k to `V3V3` (0.33 mA when low)                                                                                  | Calculated                                                                         |
| Power            | USB pull-up              | `R13` 1.5 k goes to `PA8` (`USB_PU`), not to `V3V3`, so D+ is released while the board runs from `J2`; firmware drives `PA8` high only while `VBUS_SENSE` is high. `PA8` resets to a floating input. | USB 2.0 7.1.5.1; netlist |
| Power            | VBUS sense               | `R18` 10 k from `VBUS` and `R19` 20 k to GND: 3.33 V on `PB12` at 5.0 V, 3.50 V at 5.25 V, inside the 3.6 V limit; 0.17 mA at 5 V | Calculated |
| Power            | VBUS inrush              | `C30` 10 uF, `C1` and `C2` 10 uF each and `C3` 0.22 uF are all charged at attach, because `D4` is forward-biased: about 30 uF nominal, a charge of about 150 uC at 5 V, above the 10 uF of USB 2.0 7.2.4.1. Accepted for this qualification board; a soft-start switch on VBUS is not fitted. | Calculated |
| Protection       | `F1` voltage rating      | `F1` is a 33 V part and `D1` clamps at 24.4 V, so `F1` can interrupt and hold a 15 to 24 V adapter fault; `F2` on VBUS stays at 16 V | Bourns MF-MSMF110/33X listing; Littelfuse SMAJ15A datasheet |
| Power            | Quick output discharge   | `U5` `QOD` is tied to `V3V6_SW`, so the switched rail discharges when `U5` turns off, as the datasheet describes | TI TPS22918 datasheet |
| Thermal          | Method                   | Tj = TA + P x RthetaJA, with the datasheet JEDEC RthetaJA; rails run from the 3.611 V buck output; current limit is the load at which Tj reaches 125 C               | Calculated                                                                         |
| Thermal          | `U2` LP5907 3.3 V        | Drop 0.311 V; 78 mW at 250 mA, +15 K; not limiting                                                                                                                   | TI LP5907 datasheet, RthetaJA 193.4 C/W (DBV)                                      |
| Thermal          | `U3` AP2112K-1.8         | Drop 1.811 V; 1.09 W at 600 mA, beyond 125 C; limit 0.23 A at 50 C, 0.12 A at 85 C                                                                                   | Diodes AP2112 datasheet, RthetaJA 184 C/W (SOT-25)                                 |
| Thermal          | `U4` TLV70012 1.2 V      | Drop 2.411 V; 482 mW at 200 mA, beyond 125 C; limit 0.118 A at 50 C, 0.063 A at 85 C                                                                                 | TI TLV700 datasheet, RthetaJA 262.8 C/W (DDC)                                      |
| Thermal          | `U5` TPS22918            | Loss 53 mohm x I^2; 53 mW at 1 A, +9.7 K; not limiting                                                                                                               | TI TPS22918 datasheet, RthetaJA 183.2 C/W (DBV)                                    |
| Thermal          | External load on `J4`    | The 1.8 V and 1.2 V limits above are the currents an external load on `J4` may draw                                                                                  | Calculated                                                                         |
| Thermal          | Rail load budget         | The 3.611 V rail feeds `U2`, `U3` and `U4` through `U5`. At 50 C ambient the worst case is 0.250 A (`U2` rating) + 0.230 A + 0.118 A = 0.598 A (2.16 W out); at 85 C it is 0.250 A + 0.120 A + 0.063 A = 0.433 A (1.56 W out). These are the currents at which `U3` and `U4` reach 125 C. | Calculated from the rows above |
| Thermal          | `U1` loss                | Conduction loss at the 125 C maximum RDS(on) of 160 mohm (high side) and 110 mohm (low side), D = 0.30: 45 mW at 0.598 A, 24 mW at 0.433 A. Total loss at an assumed 85 % efficiency: 0.38 W (50 C) and 0.28 W (85 C); at 80 %: 0.54 W and 0.39 W. The efficiency is assumed; the datasheet curve at 3.611 V was not read. | TI LMR33640 datasheet, section 7.5; calculated |
| Thermal          | `U1` junction temperature | With the 42.9 C/W of the datasheet table (the datasheet says it is not for design): 85 % gives Tj = 66 C at 50 C ambient and 97 C at 85 C; 80 % gives 73 C and 102 C. TI figure 9-3 shows about 28 C/W for 20 cm2 of four-layer copper, which would give lower values. The limit is 125 C. Not measured on hardware. | TI LMR33640 datasheet, sections 7.4 and 9.2.2.10; calculated |
| Thermal          | `U1` thermal vias        | Exposed pad 2.41 x 3.1 mm (`GND`) carries twelve 0.46/0.2 mm vias in a 3 x 4 grid (0.9 mm by 0.8 mm pitch), as `[[vias]]` entries of the placement sidecar; Synth has no thermal-array statement | Measured on the board file; TI LMR33640 datasheet, section 9.5.1.1, asks for 4 x 3 |
| Thermal          | `hot_buck` keepout       | 5 mm ring anchored on `U1`, exported as a rule area; its `allow` list holds the buck nets plus `GND`, `V3V3` and `V3V6`, so it is not a copper-free ring                     | .synth source; measured on the board file                                          |
| Signal integrity | USB pair                 | Full speed only; D+ 39.7 mm and D- 35.5 mm, all on `F.Cu`; the lines are not length-matched | Measured on the board file |
| Signal integrity | USB skew                 | The 8.5 mm difference is about 47 ps against a 4 ns minimum edge; the `USB` class declares `edge_rate medium`; no `diff_pair` is declared | Measured on the board file; 5.5 ps/mm |
| Signal integrity | Net classes              | `PWR` 0.6 mm (about 1.6 A), `PWR_LOW` 0.3 mm (about 1.0 A), `GNDC` 0.4 mm, `BUCK_SW` 0.6 mm on `F.Cu`, signals 0.2 mm                                                | IPC-2221, 10 K rise; .synth source                                                 |
| Signal integrity | Return vias              | `XTAL` is locked to `F.Cu`; `SPI` may use `F.Cu`, `In2.Cu` and `B.Cu`; `USB` may use `F.Cu` and `B.Cu`. Synth lists 44 layer changes without a return via within 0.8 mm as advisories (`W-SYNTH-DRC-016`)                                                                                             | .synth source                                                                      |
| Assembly         | Connectors on their edges | `J1` (USB-C) courtyard 0.05 mm and `J3` 0.73 mm from Edge.Cuts; the receptacle's mating face is flush with the edge | Measured on the board file |
| Assembly         | Headers inboard          | `J4` 2.73 mm and `J2` 2.73 mm from the edge | Measured on the board file |
| Assembly         | Other parts              | The nearest part courtyards are `C1`, 0.74 mm, and `R11`, 0.79 mm, from the edge; the LEDs are 2.47 mm (`D7`) and 3.19 mm (`D8` to `D10`) from it | Measured on the board file |
| Assembly         | Through-hole to SMD pad  | At least 1.388 mm (`J1` shield to `D3` pad 1; then 1.409 mm at `D3` pad 2 and 1.430 mm at `F2` pads 1 and 2), under the JLCPCB rule of 2.1 mm; Synth's DFM check lists 13 such dangers | Measured on the board file |
| Assembly         | Mounting holes           | Nearest courtyard 3.36 mm (`C1`) from the `H1` centre and 3.38 mm (`R15`) from the `H2` centre | Measured on the board file |
| Assembly         | Via rings                | 0.13 mm (0.46/0.2 mm), at the `jlc-filled-via` floor | Measured on the board file |

### Sourcing

| Item                         | Status                      | Notes                                                                                                                                                                                                                                   |
| ---------------------------- | --------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| MCU choice                   | Registry part `stm32f103c8` | Picked from the registry MCUs (ATmega328P, ESP32-C3 and WROOM-32, nRF52840, RP2350, STM32F103C8, STM32G030 variants); the board needs a USB full-speed device, a 72 MHz core and an external SPI flash on a hand-solderable 0.5 mm LQFP |
| `stm32f103c8` registry entry | Extended                    | Adds the `usb_dn` and `usb_dp` capability tags (and the differential USB pin types) on PA11 and PA12, and the `spi_cs` tag on PB12                                                                                                      |
| `U7` flash                   | Registry part               | The registry 128 Mbit W25Q128 with the 208 mil outline of the JVSIQ part                                                                                                                                                                |
| `U4` regulator               | DDC package                 | The package that LCSC lists                                                                                                                                                                                                             |
| `U2` LP5907                  | LCSC `C80670`               | The registry LCSC number pointed at another part                                                                                                                                                                                        |
| `R3` 3.83 k                  | Yageo, LCSC `C482840`       | LCSC has no UNI-ROYAL 3.83 k                                                                                                                                                                                                            |
| `J4`                         | DigiKey                     | No LCSC listing                                                                                                                                                                                                                         |
| `J2`, `J3`, `J4`             | Hand-fit                    | Through-hole parts                                                                                                                                                                                                                      |
| `L1` Bourns SRN6045TA-6R8M   | At risk                     | One distributor lists the part as discontinued                                                                                                                                                                                          |
| Stock                        | Not firm                    | The part pages were read in 2026-11                                                                                                                                                                                                     |

## Not verified by Synth

| Area                         | What is not verified                                                                                       |
| ---------------------------- | ---------------------------------------------------------------------------------------------------------- |
| Junction temperature of `U1` | Estimated from an assumed 80 to 85 % efficiency; the efficiency curve at 3.611 V was not read and nothing was measured. |
| Buck output from USB         | The current `U1` can deliver at 3.79 V is not stated, because its efficiency curve was not read.           |
| Thermal array                | The twelve vias (3 x 4) match the 4 x 3 count TI recommends; the effect on the junction temperature was not measured. |
| Thermal array in the source  | The twelve vias are in the placement sidecar, not a Synth statement. No copper area per hot part is declared. |
| Courtyard fill               | 50.9 % by courtyard bounding box of the parts (54.1 % with the mounting-hole keepouts), above the Class C target of 30 %; Synth's own fill metric was not re-run. |
| Unused rails                 | The 1.8 V and 1.2 V rails carry no load on the board.                                                      |
| Low-rail limits              | `U3` and `U4` exceed 125 C at their rated current; see the thermal rows in Design figures.                 |
| Via rings                    | A 0.20 mm annular ring is not met by the 0.46/0.2 mm vias. |
| JLCPCB reports               | No JLCPCB DFM or BOM-matching run is recorded for this package. Synth's own DFM check lists 13 through-hole-to-SMD, 20 silk-to-hole, 13 silk-to-pad, 15 solder-mask-opening and 2 pad-to-pad dangers. |
| Fiducial keepout             | `FID1` to `FID3` are placed, but Synth has no copper-free keepout for a fiducial. The nearest via is 3.2 mm from a fiducial centre, so a 2 mm keepout holds on this board by measurement, not by a rule. |
| `hot_buck` keepout           | The `allow` list gained `VIN_RAW` (the 12 V input before the reverse diode) and `V3V3` (the pull-up `R1` on the power-good pin). With the parts this close, those nets have to pass inside the 5 mm ring. |
| Green LED                    | `D8` changed from `led_green_0603` (now obsolete in the registry) to the reviewed `ltst_c190kgkt`, a yellow-green (574 nm) part. Its current at 3.3 V through `R6` was not re-calculated. |
| USB ESD capacitance          | `D5` is 0.5 pF typical per channel (TI SLVSBO7O); the `D11` and `D12` CC clamps (PESD5V0S1BA) are 35 pF typical, 45 pF maximum (Nexperia datasheet): read, and harmless on CC. |
| Stock                        | The stock is not firm.                                                                                     |
| Independent sign-off         | The independent PCB review required by #40 is still open.                                                  |
