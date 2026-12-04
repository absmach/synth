# Raspberry Pi CM4 industrial carrier (Class D, board 1)

A carrier for a Raspberry Pi Compute Module 4. The module sits on two Hirose DF40C-100DS-0.4V(51) 100-pin receptacles. The carrier adds Gigabit Ethernet, a four-port USB 2.0 hub on two stacked USB-A receptacles, HDMI0, a microSD socket, two 22-pin FFC connectors (CAM0 and DSI0), a 40-pin GPIO header, an RTC with a coin cell, a fan header and a 12 V input with a 5 V / 3.3 V power chain. The board has six copper layers on the JLCPCB HDI process and measures 100 x 80 mm.

It is Class D board 1 of 4 under #41, specified in #407: a board that tests Synth on a 200-pin module interface, a multi-rail power chain and many high pin-count interfaces. The board is **not fabricated, not powered and not hardware-tested**. It is routed and passes KiCad DRC, but it is not qualified: the simulation, signal-integrity, EMC, thermal, mechanical-fit and fabrication reviews have not been done. The authored parts were reviewed against their datasheets (pinout, ratings, LCSC number) by Steve Munene on 2026-12-04: `tps2553_sot23_6`, `usb2514b`, `pcf85063atl`, `rj45_ude_rb1_125b8g1a`, `microsd_molex_47219_2001`, `usb_a_stacked_cui_uj2_adh_th`, `ffc_22p_hirose_fh12_22s_0_5sh`, `coin_cell_keystone_1058`, `xtal_24mhz_3225`, `xtal_32k768_3215` and the two `hirose_df40c_100ds_0v4_51` parts. See [Not verified by Synth](#not-verified-by-synth).

The prompt to reproduce the board is in [`PROMPT.md`](PROMPT.md), written from the finished board.

## The board

### Parts

| Group          | Parts                                                                                                                                                                                         |
| -------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Power entry    | `J1` JST XH 2-pin 12 V input, `F1` PTTC SMD1812P260TF/16 (2.6 A hold at 23 C, 16 V), `Q1` Diodes DMP3098L reverse-polarity P-FET (drain on the fused input, source on the protected rail, gate to ground through `R_G1`, clamped to the source by the `D_G1` 12 V zener), `D1` SMAJ15A TVS, `C1` 47 uF, `C2` 10 uF, `C3` 220 nF. |
| 5 V            | `U1` TI LMR33640 (400 kHz) with `L1` 6.8 uH, power-good `PG_5V`. The rail is rated 3 A; the regulator itself is a 4 A part. |
| 3.3 V          | `U2` TI LMR38010 (1 A, 33k RT = 784 kHz) with `L2` 6.8 uH. `PG_5V` enables `U2`, `PG_3V3` is a test point. A ferrite bead `L_FB1` feeds `+5V_AUX`. There is no 1.8 V stage: `J_VREF` takes the CM4 `GPIO_VREF` from the module's own 3.3 V or 1.8 V rail. |
| CM4 interface  | `J_CM4A` (CM4 pins 1 to 100) and `J_CM4B` (pins 101 to 200), Hirose DF40C-100DS-0.4V(51), LCSC C597931. 143 pins are used and 57 are not connected.                                           |
| USB hub        | `U4` Microchip USB2514B (self-powered, individual port power and over-current sensing), a 24 MHz crystal `Y1`, four TPS2553 current-limited port switches (`ILIM` 46.4 k, 506 mA minimum and 629 mA maximum limit, `FAULT` to the hub `OCS_N` input with the 10 k pull-ups to `+3V3`), a PRTR5V0U2X ESD array per port, two stacked USB-A receptacles `J_USB1` and `J_USB2` (Same Sky UJ2-ADH-3-TH). |
| Ethernet       | `J_ETH` UDE RB1-125B8G1A 10/100/1000BASE-T magjack with four PRTR5V0U2X ESD arrays. The four CM4 pairs go to TD1 to TD4, and the centre tap is decoupled with 100 nF (`C_TCT`).                |
| HDMI           | `J_HDMI` HDMI-A receptacle for HDMI0, a PRTR5V0U2X on each TMDS pair, `U9` TXS0108E for the DDC level shift, a TPS2553 for the connector 5 V (`ILIM` 60.4 k, 387 mA minimum and 491 mA maximum limit, enabled by CM4 `GPIO5` as `HDMI_5V_EN` with a 100 k pull-up to `+3V3`, `FAULT` pulled up and brought to `TP_HDMI_FLT`). HDMI1 is not connected.                          |
| microSD        | `J_SD` Molex 47219-2001 (4-bit, no card-detect), VDD switched by a TPS22918 from `SD_PWR_ON`, 10 k pull-ups, PRTR5V0U2X ESD.                                                                  |
| Camera/display | `J_CAM` and `J_DSI`, Hirose FH12-22S-0.5SH(55) 22-pin 0.5 mm FFC, 2-lane. They share `SCL0` and `SDA0`.                                                                                       |
| GPIO           | `J_GPIO1` and `J_GPIO2`, two 1x20 headers that make the 2x20 Raspberry Pi header with all 28 CM4 GPIOs.                                                                                      |
| RTC            | `U12` NXP PCF85063ATL, `Y2` KDS DST310S 32.768 kHz, `J_BT1` Keystone 1058 CR2032 holder. VDD is diode-ORed from +3V3 and the coin cell.                                                       |
| Controls       | `SW1` GLOBAL_EN tactile switch, `J_BOOT` nRPIBOOT jumper, `J_VREF` GPIO_VREF selection (1-2 `CM4_3V3`, 2-3 `CM4_1V8`), a 2-pin fan header with a flyback diode.                                         |
| Indicators     | Ethernet and Pi activity LEDs driven by the CM4 outputs, and a power LED.                                                                                                                      |
| Test points    | `TP_*`, ten 1.5 mm pads on the **back** side (`B.Cu`): `5V`, `3V3`, `CM4_3V3`, `CM4_1V8`, `RUN_PG`, `nEXTRST`, `GLOBAL_EN`, `PG_5V`, `PG_3V3` and `HDMI_FLT`.                        |
| Mechanical     | Four M2.5 mounting holes `H1` to `H4` in the corners. Edge connectors point off the board: `J_ETH`, `J_HDMI` and `J_USB1` on the right edge, `J_USB2` on the bottom edge.                      |

### Layout

| Item                | Value                                                                                                                                                                                                  |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Outline             | 100.0 x 80.0 mm                                                                                                                                                                                        |
| Copper layers       | 6: `F.Cu` and `B.Cu` signal, `In1.Cu` and `In4.Cu` ground, `In2.Cu` and `In3.Cu` signal                                                                                                               |
| Process             | `jlc-hdi`: 0.1 mm drill, 0.25 mm via, 0.1 mm track and clearance. This replaces the 4-layer `jlc-filled-via` process in #407, because the 0.4 mm DF40 cannot escape on two signal layers (see Deviations). |
| BOM lines           | 178: 164 parts plus 4 mounting holes and 10 test points, which are board features with no part |
| Parts in the CPL    | 164 |
| Nets                | 156 |
| Track segments      | 4403, 11133 mm in total |
| Vias                | 807: 524 of 0.25/0.1 mm, 196 of 0.6/0.1 mm, 80 of 0.6/0.3 mm, 6 of 0.3/0.1 mm and 1 of 0.4/0.1 mm |
| Zones and planes    | A `GND` pour on `F.Cu`, `In1.Cu`, `In4.Cu` and `B.Cu`. Supply nets are routed as tracks.                                                                                                              |
| Fab package         | `fab/gerbers.zip` (18 files: 13 Gerber layers, two drill files, two drill maps and the job file), `fab/bom.csv` and `fab/cpl.csv`                                                                       |
| 3D models           | `models/` holds the board model `cm4_carrier.step` and the five parts KiCad does not ship. The other parts use KiCad's own models through `${KICAD10_3DMODEL_DIR}` and are not vendored. The board file reaches the custom models by `${KIPRJMOD}/../models/`. |
| Schematic           | `images/schematic.pdf`: 5 vector pages (the root sheet and four sheets), plotted by `kicad-cli sch export pdf`.                                                                                         |

The custom 3D models are `UDE_RB1-125B8G1A.step` (`J_ETH`), `Same_Sky_UJ2-ADH-3-TH.step` (`J_USB1`, `J_USB2`), `Molex_47219-2001_microSD.step` (`J_SD`), `Hirose_DF40C-100DS-0.4V-51.step` (`J_CM4A`, `J_CM4B`) and `DFN-10_PCF85063ATL.step` (`U12`). Four come from EasyEDA/LCSC through `easyeda2kicad` and the USB-A is the manufacturer's. Their offsets and rotations were checked by eye on renders, not measured. The mounting holes and test points have no body. [`models/README.md`](models/README.md) records the source, terms and placement of each.

### Checks

| Check                                 | Result                                                         | Notes                                                                                                                                                                              |
| ------------------------------------- | -------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| KiCad DRC (10.0.7)                    | 0 errors, 0 unconnected, 0 warnings | Run on the committed `kicad/cm4_carrier.kicad_pcb` with and without `--refill-zones`: the zone fills in the file are current, so both give the same result. |
| KiCad ERC (10.0.7)                    | 0 errors, 2 warnings | Run on the schematic exported from `cm4_carrier.synth`: one `lib_symbol_issues` (`Q1` Si2301CDS is not in KiCad's `Transistor_FET` library) and one `label_multiple_wires`. |
| Synth ERC                             | 0 errors, 67 warnings, 2 info | `synth validate` reports 69 diagnostics, every one triaged and pinned by a test (26 benign, 43 tool limitation, 0 human sign-off: every authored part is now reviewed); `synth dump-ir` lowers the source with no netlist errors (178 components, 156 nets). |
| Synth sim (UVLO)                      | 2 PASS, 0 FAIL | `synth sim` on `cm4_carrier.sim.toml`: `uvlo_on` 1.22616 V and `uvlo_off` 1.13079 V inside the LMR33640 EN window. The deck sources `VIN_PROT` at 9.0 V directly; `Q1` is now the channel drop, not a diode drop, so the buck input sits close to it. |
| Routing                               | All 156 nets routed | KiCadRoutingTools completed the nets touched by the netlist change on the committed copper; see Routing history below. |
| Test points on the back side          | All ten on `B.Cu`, DRC clean | The nine kept points stayed where they were; `TP_HDMI_FLT` was placed on the back directly. |
| Synth validate                        | Finishes, 0 errors | `synth validate` ran to completion in this checkout (release build, 136 s). |
| Synth check `--fab`                   | **INCOMPLETE** (exit 3) | Run 2026-12-04 on `main` at `f1ec5768`, KiCadRoutingTools `87596863`, shipped registry only. `source` and `simulation` pass, `manufacturing` fails, `drc` is blocked: the router rejects the declared `J_CM4A` escape (`exit_code 4`, `reason: rejected`). The escape check also reports no track gap between pads on `J_CAM`, `J_DSI`, `J_HDMI` (0.5 mm pitch) and `J_SD` (1.1 mm). There is no release verdict. |
| Gerbers plotted from refilled zones   | Yes                                                            | Plotted with `kicad-cli pcb export gerbers` from the committed board.                                                                                                              |

#### Routing history

Qualification review fixes (SYN-407, after the review of draft PR 555): the netlist changed in eight places (see `Design figures`). The committed board was updated, not re-routed from scratch. The 20 footprints of the 1.8 V stage and of the old `CT` capacitors were removed, 13 parts were added (five `ILIM` and `EN`/`FAULT` resistors on the front beside `U5` to `U8` and `U10`, and the four USB and one HDMI input capacitors, the `EN` and `FAULT` pull-ups and `TP_HDMI_FLT` on the back directly under or beside the switch pins, because the front is full), the copper on every net whose pads changed was ripped (206 items, then 194 more under the new parts), and KiCadRoutingTools (main 6d1d8dc3, fab overrides via 0.25, drill 0.1, annular 0.075, 6 layers) completed the open nets. One net (`GPIO12`) came out of that run at 0.076 mm and was re-routed alone at 0.1 mm. KiCad DRC then reports no error and nothing unconnected. The input capacitors of the four USB switches and the HDMI switch are 3 to 6 mm from the `IN` pin through the board, not beside it.

Gate clamp (SYN-407): `D_G1` (BZT52C12, SOD-123) was added on `B.Cu` under `Q1` at the same incremental update, with no full re-route. The copper of `VIN_GATE`, `VIN_PROT` and `SD_CT` under the new pads (10 items) was ripped and KiCadRoutingTools re-routed those three nets (3 of 3 routed, 11 of 11 pads connected, via 0.25, drill 0.1). KiCad DRC then reports 0 violations and nothing unconnected.

Placement was reworked after review: the 82 decoupling and bulk caps and the resistors that sit next to an IC were moved beside the IC pin of their net (median 5.2 mm pad to pin, none farther than 13 mm; 22 parts with no free spot near their pin stayed where they were). The copper that conflicted with the new positions, 508 items, was ripped, and the 87 nets it touched were re-routed with KiCadRoutingTools (the DF40 fanout was kept). Two design defects were fixed in `cm4_carrier.synth` in the same pass: the 5 V buck `EN` pin (`U1.en`) was not connected to the UVLO divider (`net "EN_5V"`), and the `D_PWR` and `D_3V3` status LEDs had floating anodes (`net "LED_5V_A"`, `net "LED_3V3_A"`).

The board was routed with KiCadRoutingTools on the 6-layer HDI profile, using the CM4 `underpad` escape on `In2.Cu` and `In3.Cu`. The fanout escaped 57 of 57 signals, and the route reached 359 of 360 pad pairs. A targeted re-route of `DSI_D1_N` closed the last one. In a later review the two FFC connectors were turned 180 degrees so that the cable entry faces the board edge; the 20 nets that touch them (the camera and display lanes, `SCL0`, `SDA0`, `GPIO22`, `HUB_OCS1`, `USB2_N`, `USB3_P` and `+3V3`) were ripped up and re-routed with KiCadRoutingTools, and the vias set back to 0.1 mm drill.

The test points were first on the top side. They were moved to the back side **after** routing on a review request. Flipping them in place was not possible, because the back layer is already a routing layer and ten of the eleven pads landed on back-side copper of other nets (34 DRC violations). For each test point a script found a clear spot on `B.Cu` next to a via of the same net (or placed a new 0.25/0.1 mm via on its front-side track), added a short back-side link, removed the old front-side stub and flipped the footprint. All eleven moved less than 6 mm (eight by less than 0.5 mm), and the placement sidecar holds the final positions with `layer = "bottom"`. The route could not be re-run end to end: on the current `main`, KiCadRoutingTools rejects the DF40 escape for this board (`declared escape of J_CM4A left 57 of 57 requested ball(s) unescaped` with revision `9399bfb`, and an escape rejection with `87596863`). The routed board is therefore a committed artefact, not one that this checkout reproduces.

### Design figures

| Area           | Item                         | Value                                                                                                                                                                         | Basis                                        |
| -------------- | ---------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------- |
| Power          | Input                        | 12 V from `J1` through `F1` (2.6 A hold at 23 C, 2.00 A at 60 C, 1.63 A at 85 C, from its datasheet), `Q1` reverse-polarity P-FET (-30 V, 3.8 A), `D_G1` BZT52C12 gate clamp and `D1` SMAJ15A | datasheets, see Sourcing |
| Power          | Gate clamp                   | `D_G1` BZT52C12 from the `Q1` gate (anode) to `VIN_PROT` (cathode): Vz 11.4 V to 12.7 V at 5 mA holds the gate-source voltage at -12.7 V at most when `D1` clamps at 24.4 V, inside the 20 V `Vgs` limit of the DMP3098L. `R_G1` (100k) limits the current to (24.4 - 11.4) / 100k = 0.13 mA, 1.7 mW at 12.7 V, against 500 mW. | Diodes BZT52C series datasheet DS18004 Rev. 38-2, page 2 |
| Power          | 12 V input current           | 5 V x 3 A = 15 W, plus the 3.3 W of the 3V3 stage counted again as a bound (it is inside the 3 A, fed from `+5V_AUX`) = 18.3 W out. At 90 % efficiency and 12 V: 18.3 / 0.9 / 12 = 1.69 A, under the 2.00 A hold at 60 C. **Maximum ambient 60 C.** At the 9 V UVLO the same load is 2.26 A, above 2.00 A, so the limit holds for a 12 V supply only. The 3 A is a rail budget: four USB ports at 500 mA, HDMI at 500 mA and the CM4 at 1.4 A typical can add up to more. | design, F1 datasheet |
| Power          | `+5V` rail (3 A)             | CM4 `+5V` pins, four USB port switches, the USB hub 3V3 LDO input path, the HDMI 5 V switch and the fan header                                                                | design                                       |
| Power          | `+3V3` rail (1 A)            | USB2514B, the microSD switch input, both FFC connectors, the HDMI DDC A side, the RTC, the LEDs and the 40-pin header 3V3 pins                                                | design                                       |
| Power          | `GPIO_VREF`                  | Selected on `J_VREF` from the module's own `CM4_3V3` (1-2, default) or `CM4_1V8` (2-3). There is no 1.8 V regulator on the carrier.                                                                                         | design                                       |
| Power          | CM4 current                  | 1.4 A typical, 600 mA on `CM4_3V3` and `CM4_1V8`                                                                                                                               | Raspberry Pi CM4 datasheet                   |
| Sequencing     | CM4 order                    | `+5V`, `GLOBAL_EN`, `+3V3`, the module's own `+1V8` at least 1 ms after `+3V3`, `RUN_PG` at least 10 ms after `+1V8`, `nEXTRST` at least 1 s after `RUN_PG`                                      | CM4 datasheet section 5.1, page 25           |
| Sequencing     | Carrier order                | `PG_5V` (open drain, 100 k to `+5V`) drives `U2.EN`. `PG_3V3` (open drain, 100 k to `+3V3`) is a test point. The 3.3 V rail comes up after `+5V` is good. The `U1` UVLO divider ratio is simulated; the PG/EN levels and the timing are designed in, not simulated. | design, LMR33640 and LMR38010 datasheets |
| CM4 connector  | DF40C-100DS-0.4V(51)         | 100 positions, 0.4 mm pitch, 0.3 A per contact, 1.5 mm mated height                                                                                                            | Hirose product page                          |
| Differential   | Declared impedance           | 100 ohm for Ethernet, HDMI, CAM and DSI, 90 ohm for USB. The router does not guarantee coupled routing, length matching or a reference plane.                                  | declared in the source                       |
| Test points    | Side                         | Back side (`B.Cu`), ten pads                                                                                                                                                | review request, see Routing history        |

### Sourcing

| Item           | Status                                                          | Notes                                                                                                                                                                  |
| -------------- | --------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| BOM            | 31 lines sourced, 99 generic, 34 not sourced, 14 board features | Status as recorded in `fab/bom.csv`. The 99 generic lines are passives with no fixed part number. The 34 not-sourced lines have no LCSC number in the registry yet (for example `D1` SMAJ15A and the PRTR5V0U2X arrays). |
| Part pages     | Read in 2026-11                                                 | Stock is not firm and was not checked at order time.                                                                                                                   |
| `J_BT1`        | Keystone 1058, LCSC number not found                            | Alternate QIJEY CR2032-BS-5-1 (C70379) has a different footprint.                                                                                                      |
| `Y1`           | ECS-240-12-33Q-JES-TR, LCSC number not found                    | Pad map corrected to the ECS ECX-33Q datasheet: pads 1 and 3 are the crystal, pads 2 and 4 are ground.                                                                 |
| `J_ETH`        | UDE RB1-125B8G1A, LCSC C363353                                  | Replaces the Pulse JXD6-0001NL, which is 100BASE-TX only.                                                                                                              |

## Deviations from #407

- **6 layers and `jlc-hdi` instead of 4 layers and `jlc-filled-via`.** The 0.4 mm-pitch DF40 cannot escape on two signal layers, and its 0.46 mm via does not fit the pitch. The HDI tier (0.1 mm drill, 0.25 mm via) does. The user approved the stackup and process change. The via-in-pad fill and cap needed for this tier are not confirmed with a fabricator.
- The CM4 has no VBAT or RTC pin (datasheet Table 6), so the RTC is a standalone PCF85063ATL with a CR2032, not a diode to a CM4 VBAT pin.
- The first Ethernet part (Pulse JXD6-0001NL) is 100BASE-TX. It is replaced by the UDE RB1-125B8G1A (1000BASE-T).

## Not verified by Synth

The following is not verified by Synth, and this board has not been powered. The one simulated check is named in the Power-up sequencing row.

| Area                      | What is not verified                                                                                                                                                                                                                              |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Release path              | `synth validate` finishes (exit 0, 0 errors, about 2.5 minutes with a release build), and `synth check --fab` returns INCOMPLETE (see Checks), so there is no release verdict. The Gerbers, BOM and placement files in `fab/` were made directly with `kicad-cli`. They are not release evidence: parts are unreviewed and the HDI via-in-pad fill is unconfirmed. |
| Reproducibility           | There is no two-run determinism check, and the route cannot be re-run on the current `main` (see Routing history).                                                                                                                                 |
| Power-up sequencing       | The power-good chain and the CM4 sequence are designed in, not simulated. No timing was measured.                                                                                                                                                  |
| Signal integrity          | No eye diagram, no TDR, no compliance test for Ethernet, USB or HDMI. Synth's impedance estimate is a closed-form approximation, not a field solver.                                                                                              |
| EMC                       | No radiated or conducted emissions, no ESD gun test, no surge test. The TVS and ferrite bead are chosen from datasheets.                                                                                                                           |
| Thermal                   | The LMR33640 at the 3 A rail rating and the LMR38010 at 1 A have exposed pads on GND copper with via-in-pad, but there is no thermal simulation or measurement. The 4 A figure is the regulator rating, not a measured board limit.                              |
| CM4 compatibility         | The pin map is from Table 6, but no CM4 was fitted. The DF40 rating and the 1.5 mm mated height are from the Hirose page.                                                                                                                         |
| Interfaces                | No hub was enumerated and no card, camera, display or battery was fitted. The FFC pinout is the Raspberry Pi 22-pin pinout, not a Synth check.                                                                                                      |
| Battery life and RTC      | The CR2032 life and the 32.768 kHz accuracy are not calculated or measured.                                                                                                                                                                         |
| Regulators                | The component values follow the datasheet examples. No loop measurement, load transient or efficiency measurement was done.                                                                                                                         |
| 3D models           | `models/` holds the board model `cm4_carrier.step` and the five parts KiCad does not ship. The other parts use KiCad's own models through `${KICAD10_3DMODEL_DIR}` and are not vendored. The board file reaches the custom models by `${KIPRJMOD}/../models/`. |
| Input protection          | The USB port outputs carry 1 uF and 100 nF, not the 120 uF per hub that the TPS2553 datasheet notes for USB. |
| Review                    | Every part authored for this board is reviewed: `tps2553_sot23_6` (SLVS841G), `usb2514b` (DS00001692C), `pcf85063atl` (NXP Rev. 7.3), `rj45_ude_rb1_125b8g1a` (UDE RB115260-00), `microsd_molex_47219_2001` (Molex 0472192001), `usb_a_stacked_cui_uj2_adh_th` (Same Sky UJ2-ADH-TH), `ffc_22p_hirose_fh12_22s_0_5sh` (Hirose FH12 catalog), `coin_cell_keystone_1058` (Keystone K75p4), `xtal_24mhz_3225` (ECS ECX-33Q) and `xtal_32k768_3215` (Daishinku DST310S) and the two `hirose_df40c_100ds_0v4_51` parts (Hirose specification sheet and CM4 datasheet RP-008168-DS-4), reviewed by Steve Munene on 2026-12-04 against pinout, ratings and LCSC number. No human reviewed the artifacts, and the human review gates (SI/PI, EMC, thermal, mechanical fit, fabrication, component and manufacturer review) are all open.                         |

## Commands

```
export XDG_DATA_HOME=$(mktemp -d)
B=qualification/class-d/cm4-carrier
synth dump-ir $B/cm4_carrier.synth                                   # lowers: 178 components
synth sim $B/cm4_carrier.synth                                       # 2 PASS, 0 FAIL (needs ngspice)
kicad-cli sch erc --severity-all $B/kicad/cm4_carrier.kicad_sch
kicad-cli sch export netlist --format kicadsexpr -o /tmp/cm4.net $B/kicad/cm4_carrier.kicad_sch   # FB_5V = C_FF.1 R_FB_B.1 R_FB_T.2 U1.5; VCC_5V = C_VCC.1 U1.6; EN_5V = U1.3 R_UV_T.2 R_UV_B.1
kicad-cli pcb drc --severity-all --refill-zones $B/kicad/cm4_carrier.kicad_pcb
kicad-cli sch export pdf -o $B/images/schematic.pdf $B/kicad/cm4_carrier.kicad_sch
kicad-cli pcb export gerbers --no-protel-ext $B/kicad/cm4_carrier.kicad_pcb
cargo test -p synth-cli --test cm4_carrier_board
```
