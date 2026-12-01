# Raspberry Pi CM4 industrial carrier (Class D, board 1)

A carrier for a Raspberry Pi Compute Module 4. The module sits on two Hirose DF40C-100DS-0.4V(51) 100-pin receptacles. The carrier adds Gigabit Ethernet, a four-port USB 2.0 hub on two stacked USB-A receptacles, HDMI0, a microSD socket, two 22-pin FFC connectors (CAM0 and DSI0), a 40-pin GPIO header, an RTC with a coin cell, a fan header and a 12 V input with a 5 V / 3.3 V / 1.8 V power chain. The board has six copper layers on the JLCPCB HDI process and measures 100 x 80 mm.

It is Class D board 1 of 4 under #41, specified in #407: a board that tests Synth on a 200-pin module interface, a multi-rail power chain and many high pin-count interfaces. The board is **not fabricated, not powered and not hardware-tested**. It is routed and passes KiCad DRC, but it is not qualified: the simulation, signal-integrity, EMC, thermal, mechanical-fit and fabrication reviews have not been done, and every part authored for it is unreviewed. See [Not verified by Synth](#not-verified-by-synth).

The prompt to reproduce the board is in [`PROMPT.md`](PROMPT.md), written from the finished board.

## The board

### Parts

| Group          | Parts                                                                                                                                                                                         |
| -------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Power entry    | `J1` JST XH 2-pin 12 V input, `F1` PTTC SMD1812P260TF/16 (2.6 A hold, 16 V), `Q1` Diodes DMP3098L reverse-polarity P-FET, `D1` SMAJ15A TVS, `C1` 47 uF, `C2` 10 uF, `C3` 220 nF.            |
| 5 V            | `U1` TI LMR33640 (4 A, 400 kHz) with `L1` 6.8 uH, power-good `PG_5V`.                                                                                                                          |
| 3.3 V and 1.8 V | `U2` and `U3` TI LMR38010 (1 A, 800 kHz each) with `L2` and `L3` 6.8 uH. `PG_5V` enables `U2`, `PG_3V3` enables `U3`, `PG_1V8` is a test point. A ferrite bead `L_FB1` feeds `+5V_AUX`.     |
| CM4 interface  | `J_CM4A` (CM4 pins 1 to 100) and `J_CM4B` (pins 101 to 200), Hirose DF40C-100DS-0.4V(51), LCSC C597931. 143 pins are used and 57 are not connected.                                           |
| USB hub        | `U4` Microchip USB2514B (self-powered, individual port power and over-current sensing), a 24 MHz crystal `Y1`, four TPS22918 port switches, a PRTR5V0U2X ESD array per port, two stacked USB-A receptacles `J_USB1` and `J_USB2` (Same Sky UJ2-ADH-3-TH). |
| Ethernet       | `J_ETH` UDE RB1-125B8G1A 10/100/1000BASE-T magjack with four PRTR5V0U2X ESD arrays. The four CM4 pairs go to TD1 to TD4, and the centre tap is decoupled with 100 nF (`C_TCT`).                |
| HDMI           | `J_HDMI` HDMI-A receptacle for HDMI0, a PRTR5V0U2X on each TMDS pair, `U9` TXS0108E for the DDC level shift, a TPS22918 for the connector 5 V. HDMI1 is not connected.                          |
| microSD        | `J_SD` Molex 47219-2001 (4-bit, no card-detect), VDD switched by a TPS22918 from `SD_PWR_ON`, 10 k pull-ups, PRTR5V0U2X ESD.                                                                  |
| Camera/display | `J_CAM` and `J_DSI`, Hirose FH12-22S-0.5SH(55) 22-pin 0.5 mm FFC, 2-lane. They share `SCL0` and `SDA0`.                                                                                       |
| GPIO           | `J_GPIO1` and `J_GPIO2`, two 1x20 headers that make the 2x20 Raspberry Pi header with all 28 CM4 GPIOs.                                                                                      |
| RTC            | `U12` NXP PCF85063ATL, `Y2` KDS DST310S 32.768 kHz, `J_BT1` Keystone 1058 CR2032 holder. VDD is diode-ORed from +3V3 and the coin cell.                                                       |
| Controls       | `SW1` GLOBAL_EN tactile switch, `J_BOOT` nRPIBOOT jumper, `J_VREF` GPIO_VREF selection (1-2 +3V3, 2-3 +1V8), a 2-pin fan header with a flyback diode.                                         |
| Indicators     | Ethernet and Pi activity LEDs driven by the CM4 outputs, and a power LED.                                                                                                                      |
| Test points    | `TP_*`, eleven 1.5 mm pads on the **back** side (`B.Cu`): `5V`, `3V3`, `1V8`, `CM4_3V3`, `CM4_1V8`, `RUN_PG`, `nEXTRST`, `GLOBAL_EN`, `PG_5V`, `PG_3V3` and `PG_1V8`.                        |
| Mechanical     | Four M2.5 mounting holes `H1` to `H4` in the corners. Edge connectors point off the board: `J_ETH`, `J_HDMI` and `J_USB1` on the right edge, `J_USB2` on the bottom edge.                      |

### Layout

| Item                | Value                                                                                                                                                                                                  |
| ------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Outline             | 100.0 x 80.0 mm                                                                                                                                                                                        |
| Copper layers       | 6: `F.Cu` and `B.Cu` signal, `In1.Cu` and `In4.Cu` ground, `In2.Cu` and `In3.Cu` signal                                                                                                               |
| Process             | `jlc-hdi`: 0.1 mm drill, 0.25 mm via, 0.1 mm track and clearance. This replaces the 4-layer `jlc-filled-via` process in #407, because the 0.4 mm DF40 cannot escape on two signal layers (see Deviations). |
| BOM lines           | 184: 169 parts plus 4 mounting holes and 11 test points, which are board features with no part                                                                                                        |
| Parts in the CPL    | 169                                                                                                                                                                                                    |
| Nets                | 158                                                                                                                                                                                                    |
| Track segments      | 5286, 13589 mm in total                                                                                                                                                                                |
| Vias                | 515: 397 of 0.6/0.3 mm, 111 of 0.25/0.1 mm, 6 of 0.3/0.15 mm and 1 of 0.4/0.25 mm                                                                                                                      |
| Zones and planes    | A `GND` pour on `F.Cu`, `In1.Cu`, `In4.Cu` and `B.Cu`. Supply nets are routed as tracks.                                                                                                              |
| Fab package         | `fab/gerbers.zip` (18 files: 13 Gerber layers, two drill files, two drill maps and the job file), `fab/bom.csv` and `fab/cpl.csv`                                                                       |
| 3D models           | `models/` holds the board model `cm4_carrier.step` and the five parts KiCad does not ship. The other parts use KiCad's own models through `${KICAD10_3DMODEL_DIR}` and are not vendored. The board file reaches the custom models by `${KIPRJMOD}/../models/`. |
| Schematic           | `images/schematic.pdf`: 5 vector pages (the root sheet and four sheets), plotted by `kicad-cli sch export pdf`.                                                                                         |

The custom 3D models are `UDE_RB1-125B8G1A.step` (`J_ETH`), `Same_Sky_UJ2-ADH-3-TH.step` (`J_USB1`, `J_USB2`), `Molex_47219-2001_microSD.step` (`J_SD`), `Hirose_DF40C-100DS-0.4V-51.step` (`J_CM4A`, `J_CM4B`) and `DFN-10_PCF85063ATL.step` (`U12`). Four come from EasyEDA/LCSC through `easyeda2kicad` and the USB-A is the manufacturer's. Their offsets and rotations were checked by eye on renders, not measured. The mounting holes and test points have no body. [`models/README.md`](models/README.md) records the source, terms and placement of each.

### Checks

| Check                                 | Result                                                         | Notes                                                                                                                                                                              |
| ------------------------------------- | -------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| KiCad DRC (10.0.7, `--refill-zones`)  | 0 errors, 0 unconnected, 9 warnings | Run on the committed `kicad/cm4_carrier.kicad_pcb`. The nine warnings are `track_dangling`: short stub ends left on `+3V3`, `+5V`, `+1V8`, `USB_CT1`, `SD_DAT1`, `SD_DAT3` and `SD_PWR_ON` by the re-route. They are not opens or shorts. |
| KiCad ERC (10.0.7)                    | 0 errors, 1 warning | Run on the schematic exported from `cm4_carrier.synth`: one `lib_symbol_issues` (`Q1` Si2301CDS is not in KiCad's `Transistor_FET` library). A `multiple_net_names` finding on `FB_5V` / `VCC_5V` is a real short between the buck's VCC and feedback pins and counts as an **error**, not a warning; an earlier export of this board had it. |
| Synth ERC                             | 0 blocking diagnostics                                         | `synth dump-ir` lowers the source with no netlist errors.                                                                                                                          |
| Routing                               | All 161 nets routed | KiCadRoutingTools routed the board; see Routing history below. |
| Test points on the back side          | Relocated after routing, DRC clean                             | A script moved the eleven test points to `B.Cu` and kept their nets connected. See Routing history below.                                                                          |
| Synth validate                        | Does not finish                                                | `synth validate` times out on the schematic layout, so `synth check` and `synth check --fab` report `source: fail` with `drc: unknown`. This is a tool-pipeline block, not a routing block. |
| Gerbers plotted from refilled zones   | Yes                                                            | Plotted with `kicad-cli pcb export gerbers` from the committed board.                                                                                                              |

#### Routing history

Placement was reworked after review: the 82 decoupling and bulk caps and the resistors that sit next to an IC were moved beside the IC pin of their net (median 5.2 mm pad to pin, none farther than 13 mm; 22 parts with no free spot near their pin stayed where they were). The copper that conflicted with the new positions, 508 items, was ripped, and the 87 nets it touched were re-routed with KiCadRoutingTools (the DF40 fanout was kept). Two design defects were fixed in `cm4_carrier.synth` in the same pass: the 5 V buck `EN` pin (`U1.en`) was not connected to the UVLO divider (`net "EN_5V"`), and the `D_PWR` and `D_3V3` status LEDs had floating anodes (`net "LED_5V_A"`, `net "LED_3V3_A"`).

The board was routed with KiCadRoutingTools on the 6-layer HDI profile, using the CM4 `underpad` escape on `In2.Cu` and `In3.Cu`. The fanout escaped 57 of 57 signals, and the route reached 359 of 360 pad pairs. A targeted re-route of `DSI_D1_N` closed the last one. In a later review the two FFC connectors were turned 180 degrees so that the cable entry faces the board edge; the 20 nets that touch them (the camera and display lanes, `SCL0`, `SDA0`, `GPIO22`, `HUB_OCS1`, `USB2_N`, `USB3_P` and `+3V3`) were ripped up and re-routed with KiCadRoutingTools, and the vias set back to 0.1 mm drill.

The test points were first on the top side. They were moved to the back side **after** routing on a review request. Flipping them in place was not possible, because the back layer is already a routing layer and ten of the eleven pads landed on back-side copper of other nets (34 DRC violations). For each test point a script found a clear spot on `B.Cu` next to a via of the same net (or placed a new 0.25/0.1 mm via on its front-side track), added a short back-side link, removed the old front-side stub and flipped the footprint. All eleven moved less than 6 mm (eight by less than 0.5 mm), and the placement sidecar holds the final positions with `layer = "bottom"`. The route could not be re-run end to end: on the current `main`, KiCadRoutingTools rejects the DF40 escape for this board (`declared escape of J_CM4A left 57 of 57 requested ball(s) unescaped` with revision `9399bfb`, and an escape rejection with `87596863`). The routed board is therefore a committed artefact, not one that this checkout reproduces.

### Design figures

| Area           | Item                         | Value                                                                                                                                                                         | Basis                                        |
| -------------- | ---------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------- |
| Power          | Input                        | 12 V from `J1` through `F1` 2.6 A hold, `Q1` reverse-polarity P-FET (-30 V, 3.8 A) and `D1` SMAJ15A                                                                            | datasheets, see Sourcing                     |
| Power          | `+5V` rail (4 A)             | CM4 `+5V` pins, four USB port switches, the USB hub 3V3 LDO input path, the HDMI 5 V switch and the fan header                                                                | design                                       |
| Power          | `+3V3` rail (1 A)            | USB2514B, the microSD switch input, both FFC connectors, the HDMI DDC A side, the RTC, the LEDs and the 40-pin header 3V3 pins                                                | design                                       |
| Power          | `+1V8` rail (1 A)            | Optional CM4 `GPIO_VREF` selection on `J_VREF`. The default is `+3V3`. No other load.                                                                                         | design                                       |
| Power          | CM4 current                  | 1.4 A typical, 600 mA on `CM4_3V3` and `CM4_1V8`                                                                                                                               | Raspberry Pi CM4 datasheet                   |
| Sequencing     | CM4 order                    | `+5V`, `GLOBAL_EN`, `+3V3`, `+1V8` at least 1 ms after `+3V3`, `RUN_PG` at least 10 ms after `+1V8`, `nEXTRST` at least 1 s after `RUN_PG`                                      | CM4 datasheet section 5.1, page 25           |
| Sequencing     | Carrier order                | `PG_5V` (open drain, 100 k to `+5V`) drives `U2.EN`, `PG_3V3` (open drain, 100 k to `+3V3`) drives `U3.EN`. The rails come up after `+5V` is good. Designed in, not simulated. | design, LMR33640 and LMR38010 datasheets     |
| CM4 connector  | DF40C-100DS-0.4V(51)         | 100 positions, 0.4 mm pitch, 0.3 A per contact, 1.5 mm mated height                                                                                                            | Hirose product page                          |
| Differential   | Declared impedance           | 100 ohm for Ethernet, HDMI, CAM and DSI, 90 ohm for USB. The router does not guarantee coupled routing, length matching or a reference plane.                                  | declared in the source                       |
| Test points    | Side                         | Back side (`B.Cu`), eleven pads                                                                                                                                                | review request, see Routing history        |

### Sourcing

| Item           | Status                                                          | Notes                                                                                                                                                                  |
| -------------- | --------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| BOM            | 30 lines sourced, 103 generic, 36 not sourced, 15 board features | Status as recorded in `fab/bom.csv`. The 103 generic lines are passives with no fixed part number. The 36 not-sourced lines have no LCSC number in the registry yet (for example `D1` SMAJ15A and the PRTR5V0U2X arrays). |
| Part pages     | Read in 2026-11                                                 | Stock is not firm and was not checked at order time.                                                                                                                   |
| `J_BT1`        | Keystone 1058, LCSC number not found                            | Alternate QIJEY CR2032-BS-5-1 (C70379) has a different footprint.                                                                                                      |
| `Y1`           | ECS-240-12-33Q-JES-TR, LCSC number not found                    | Pad map corrected to the ECS ECX-33Q datasheet: pads 1 and 3 are the crystal, pads 2 and 4 are ground.                                                                 |
| `J_ETH`        | UDE RB1-125B8G1A, LCSC C363353                                  | Replaces the Pulse JXD6-0001NL, which is 100BASE-TX only.                                                                                                              |

## Deviations from #407

- **6 layers and `jlc-hdi` instead of 4 layers and `jlc-filled-via`.** The 0.4 mm-pitch DF40 cannot escape on two signal layers, and its 0.46 mm via does not fit the pitch. The HDI tier (0.1 mm drill, 0.25 mm via) does. The user approved the stackup and process change. The via-in-pad fill and cap needed for this tier are not confirmed with a fabricator.
- The CM4 has no VBAT or RTC pin (datasheet Table 6), so the RTC is a standalone PCF85063ATL with a CR2032, not a diode to a CM4 VBAT pin.
- The first Ethernet part (Pulse JXD6-0001NL) is 100BASE-TX. It is replaced by the UDE RB1-125B8G1A (1000BASE-T).

## Not verified by Synth

Synth does not check any of the following, and this board has not been powered, so none of it is measured.

| Area                      | What is not verified                                                                                                                                                                                                                              |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Release path              | `synth validate` does not finish, so `synth check` and `synth check --fab` do not give a verdict. The Gerbers, BOM and placement files in `fab/` were made directly with `kicad-cli`. They are not release evidence: parts are unreviewed and the HDI via-in-pad fill is unconfirmed. |
| Reproducibility           | There is no two-run determinism check, and the route cannot be re-run on the current `main` (see Routing history).                                                                                                                                 |
| Power-up sequencing       | The power-good chain and the CM4 sequence are designed in, not simulated. No timing was measured.                                                                                                                                                  |
| Signal integrity          | No eye diagram, no TDR, no compliance test for Ethernet, USB or HDMI. Synth's impedance estimate is a closed-form approximation, not a field solver.                                                                                              |
| EMC                       | No radiated or conducted emissions, no ESD gun test, no surge test. The TVS and ferrite bead are chosen from datasheets.                                                                                                                           |
| Thermal                   | The LMR33640 at 4 A and the LMR38010s at 1 A have exposed pads on GND copper with via-in-pad, but there is no thermal simulation or measurement. The 4 A figure is the regulator rating, not a measured board limit.                              |
| CM4 compatibility         | The pin map is from Table 6, but no CM4 was fitted. The DF40 rating and the 1.5 mm mated height are from the Hirose page.                                                                                                                         |
| Interfaces                | No hub was enumerated and no card, camera, display or battery was fitted. The FFC pinout is the Raspberry Pi 22-pin pinout, not a Synth check.                                                                                                      |
| Battery life and RTC      | The CR2032 life and the 32.768 kHz accuracy are not calculated or measured.                                                                                                                                                                         |
| Regulators                | The component values follow the datasheet examples. No loop measurement, load transient or efficiency measurement was done.                                                                                                                         |
| 3D models           | `models/` holds the board model `cm4_carrier.step` and the five parts KiCad does not ship. The other parts use KiCad's own models through `${KICAD10_3DMODEL_DIR}` and are not vendored. The board file reaches the custom models by `${KIPRJMOD}/../models/`. |
| Review                    | Every part authored for this board has `reviewed_by = ""`. No human reviewed the artifacts, and the human review gates (SI/PI, EMC, thermal, mechanical fit, fabrication, component and manufacturer review) are all open.                         |

## Commands

```
export XDG_DATA_HOME=$(mktemp -d)
B=qualification/class-d/cm4-carrier
synth dump-ir $B/cm4_carrier.synth                                   # lowers: 184 components
kicad-cli sch erc --severity-all $B/kicad/cm4_carrier.kicad_sch
kicad-cli sch export netlist --format kicadsexpr -o /tmp/cm4.net $B/kicad/cm4_carrier.kicad_sch   # FB_5V = C_FF.1 R_FB_B.1 R_FB_T.2 U1.5; VCC_5V = C_VCC.1 U1.6; EN_5V = U1.3 R_UV_T.2 R_UV_B.1
kicad-cli pcb drc --severity-all --refill-zones $B/kicad/cm4_carrier.kicad_pcb
kicad-cli sch export pdf -o $B/images/schematic.pdf $B/kicad/cm4_carrier.kicad_sch
kicad-cli pcb export gerbers --no-protel-ext $B/kicad/cm4_carrier.kicad_pcb
cargo test -p synth-cli --test cm4_carrier_board
```
