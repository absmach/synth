# Irrigation controller (Class A, case 1)

A two-zone irrigation controller powered from 12 V DC. It has an input fuse, a TVS, an ideal-diode reverse-polarity stage, an AP63203 buck to 3.3 V, an STM32G030 microcontroller, two low-side solenoid drivers, two soil probes with AC excitation, a flow-pulse input and an I2C header with a current limiter, an ambient light sensor and an EEPROM. The board has two copper layers, uses the JLCPCB process and measures 58 x 54 mm.

The board answers case 1 of the Class A qualification set: a mixed power, MCU and field-wiring design. It claims only what the tables below show from the board files, the measured KiCad checks and the cited datasheets. No figure is measured on hardware.

[`PROMPT.md`](PROMPT.md) is the original request. The board departs from it in five places, listed as "Prompt deviation" rows in the parts table, each with its reason. The prompts the agent ran are in the history at `e0e004eb`.

## The board

### Parts

| Group                     | Parts                                                                                                                                                                                                                                                                                                      |
| ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Power input               | `J1` JST PH 2-pin supply connector (2.0 mm, so it cannot mate with the 2.5 mm XH valve connectors); `D_TVS_V` SMAJ13CA on `+12V_VALVE` for transients from the field cables; `F1` Bourns MF-MSMF160/24X resettable fuse (24 V, 1.6 A hold, 3.2 A trip); `D_TVS` SMAJ13CA bidirectional (13.0 V standoff, 21.5 V clamp at 18.6 A)                                                                                                                                                  |
| Ideal-diode stage         | `U_IDEAL` Texas Instruments LM74700-Q1 (SOT-23-6) driving `Q1` Diodes DMT6007LFG (60 V, 8.5 mOhm maximum at 4.5 V gate drive); `C_VCAP` and `C_VIN` (100 nF each) at the controller; `C_BULK` (100 uF, 35 V, SMD) on the output                                                                                       |
| 3.3 V buck                | `U1` Diodes AP63203WU-7 (3.8 to 32 V in, 2 A, fixed 3.3 V); input capacitors `C_IN1` (10 uF, 50 V) and `C_IN2` (100 nF); bootstrap `C_BS` (100 nF); inductor `L1` Bourns SRN6045TA-100M (10 uH); output capacitors `C_OUT1` and `C_OUT2` (22 uF); `EN` tied to `VIN` |
| MCU                       | `U2` STMicroelectronics STM32G030K8T6 (LQFP-32); supply capacitors `C_VDD1` and `C_VDD2`; reset network `R_NRST`, `C_NRST` and the tactile switch `SW_RESET`; 10-pin Cortex debug header `J_SWD` (1.27 mm, SMD)                                                                                                                     |
| MCU clock                 | 32.768 kHz LSE crystal `Y1` Epson FC-135 32.7680KF-AG0 (7 pF load) with `C_X1` and `C_X2` (4.3 pF); HSI16 is the system clock, because the LQFP-32 has no HSE crystal oscillator                                                                                                                           |
| Valves 1 and 2            | Per valve: a JST XH 2-pin connector (`J_VALVE1`, `J_VALVE2`); a low-side ZXMS6004DG self-protected MOSFET (`Q_V1`, `Q_V2`) with a 100 ohm gate resistor and a 100 k pull-down; a 1N5819HW flyback diode (`D_FLY1`, `D_FLY2`)                                                                                                       |
| Valve short-circuit protection | Per valve, in the ZXMS6004DG itself: a current limit (0.7 A minimum, 1.7 A typical at 3 V drive), thermal shutdown with automatic restart and short-circuit protection up to 36 V; no shunt and no firmware involved |
| Prompt deviation: buck    | `PROMPT.md` asks for an MP2307. The board uses the AP63203, because the MP2307 is not recommended for new designs. |
| Prompt deviation: TVS     | `PROMPT.md` asks for a unidirectional SMAJ13A. The board uses the bidirectional SMAJ13CA, so a reversed supply does not forward-bias it and open `F1`, and adds `D_TVS_V` on `+12V_VALVE` for field-cable transients. |
| Prompt deviation: supply connector | `PROMPT.md` asks for a JST XH supply connector. The board uses a PH 2-pin, so the supply cannot be cross-mated with the 2.5 mm XH valve connectors. |
| Prompt deviation: valve drivers | `PROMPT.md` asks for AO3400A MOSFETs with shunt current sensing. A firmware trip cannot protect that driver from a hard short, so the board uses ZXMS6004DGQ-13 self-protected switches without a shunt. |
| Prompt deviation: light sensor | `PROMPT.md` asks for an APDS-9301. No verified registry part exists for it, so the board uses the LTR-303ALS-01, an I2C ambient light sensor at address 0x29. |
| Soil probes 1 and 2       | Per probe: a JST PH 3-pin connector (`J_SOIL1`, `J_SOIL2`; the probe is a two-electrode probe on pins 1 and 2, pin 3 GND only drains the cable shield and is terminated at the connector); AC excitation from two GPIOs through 10 k resistors (`R_S1`, `R_D1`, `R_S2`, `R_D2`); both probe nodes sampled through 1 k and 10 nF filters                                                                                                   |
| Flow input                | `J_FLOW` JST PH 3-pin; supply limiter `R_FSUP` (100 ohm, 2 W, 2512) between `+12V_VALVE` and pin 3 (pin 1 GND, pin 2 pulse); pull-up `R_FPU`; series resistor `R_FS`; BAT54S clamp `D_FCL` to GND and `+3V3` on the pulse input; filter `C_FL` (1 nF)                                                                                                                                                                              |
| I2C                       | `J_I2C` JST PH 4-pin; 4.7 k pull-ups `R_SDA` and `R_SCL`; `U_I2C` TI TPS2553 current limiter (`R_ILIM` 180 k, `C_LS_IN`) on the connector 3.3 V; `U4` Lite-On LTR-303ALS-01 ambient light sensor and `U5` Microchip 24LC256 EEPROM, each with a 100 nF capacitor                                                                                                                                     |
| Humidity sensor           | None on the board. A breakout attaches to the I2C header at address 0x44.                                                                                                                                                                                                                                  |
| Field-wiring protection   | PRTR5V0U2X ESD arrays at the soil and I2C connectors (`D_ESD_S1`, `D_ESD_S2`, `D_ESD_I2C`); SMAJ15A TVS on the flow input (`D_ESD_FL`)                                                                                                                                                                     |
| Indicators                | `D_PWR` green (Lite-On LTST-C190KGKT); `D_VALVE` and `D_12V` amber (KENTO KT-0603Y); each with a series resistor                                                                                                                                                                                            |
| Test points               | `TP_VIN`, `TP_12V`, `TP_3V3`, `TP_GND`, `TP_NRST`, `TP_SWDIO`, `TP_SWCLK`, `TP_SDA`, `TP_SCL`, `TP_FLOW`, `TP_SOIL1`, `TP_SOIL2`, `TP_V1`, `TP_V2`, all on the bottom side of the board |
| Mechanical                | Four M2.5 mounting holes (2.7 mm clearance holes, `mounting_hole_m2_5_clearance`) `H1` to `H4`, one in each corner, each 4.0 mm from its two board edges                                                                                                                                                                                                                                                  |

### Layout

| Item                    | Value                                                                                                                                                                                                     |
| ----------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Outline                 | 58.0 x 54.0 mm, declared in the source (`outline 58mm x 54mm`); every part except the test points is on the top |
| Copper layers           | 2                                                                                                                                                                                                         |
| Stackup                 | 1.6 mm board thickness; JLCPCB process; no layer stackup is defined in the board file                                                                                                                     |
| Parts in the BOM        | 94 lines: 76 parts and 18 board features (4 mounting holes, 14 test points)                                                                                                                              |
| Parts placed in the CPL | 76                                                                                                                                                                                                        |
| Nets                    | 43                                                                                                                                                                                                        |
| Track segments          | 672 |
| Vias                    | 110: 109 at 0.6/0.2 mm and 1 at 0.46/0.2 mm |
| Track length            | 1338.7 mm |
| Zones and planes        | GND pour on F.Cu and on B.Cu; four keepout zones at the screw heads of `H1` to `H4` on both layers                                                                                                        |
| Fab package             | `fab/gerbers.zip` (copper, mask, paste, silkscreen, edge cuts, PTH and NPTH drill files and maps, job file), `fab/bom.csv`, `fab/cpl.csv`; STEP model in `models/`; images and schematic PDF in `images/` |
| 3D models               | Every part that KiCad's 3D library has a model for uses that model, through `${KICAD10_3DMODEL_DIR}`. `models/` holds the STEP file the library lacks (`Fuse_1812_4532Metric.step`, a simplified body) and the test-point model and the board model `irrigation_controller.step`. The board file reaches them by `${KIPRJMOD}/../models/`. Mounting holes have no body. |
| Courtyard fill          | 51.6 % on the top: courtyard bounding boxes of the 76 parts (1616 mm2, round courtyards by their circle) over the 58 x 54 mm board; 56.0 % if the four mounting-hole keepout courtyards (139 mm2) are counted. Synth's own fill metric was not re-run |
| Reference labels        | Hidden in the board file except `U1`, `U2`, `U4`, `U5`, `U_IDEAL`, `U_I2C`, `F1`, `Q1`, `Q_V1`, `Q_V2`, `L1` and the connectors (`J1`, `J_VALVE1`, `J_VALVE2`, `J_FLOW`, `J_I2C`, `J_SOIL1`, `J_SOIL2`, `J_SWD`), as in `qualification/class-d/din-io` |
| Connector edges         | `J1`, `J_VALVE1`, `J_VALVE2`, `J_SOIL1`, `J_SOIL2`, `J_FLOW` and `J_I2C` are flush with the board edge (courtyard 0.0 mm from Edge.Cuts), as on the original board; `J_SWD` is a surface-mount header placed near the right edge |
| Schematic               | `images/schematic.pdf`: vector pages, one per sheet, plotted by `kicad-cli sch export pdf`. |

### Layout distances

Distances are pad centre to pad centre on the board file. "Floor" is the closest position at which the part's courtyard does not overlap the courtyard of the part it serves, ignoring every other part; `reproduce/layout/mindist.py` computes it from the footprints in the board file (rotations 0, 90, 180 and 270, 0.05 mm steps) and `reproduce/layout/limits.py` prints the table. KiCad rejects overlapping courtyards in the release check, so no part can be closer than its floor. A part above its floor is held back by a neighbour or a connector.

| Part to pin                                  | Measured | Floor   | Before the review fixes |
| -------------------------------------------- | -------- | ------- | ----------------------- |
| `C_IN2` 100 nF to `U1` VIN                   | 1.82 mm  | 1.48 mm | 4.6 mm                  |
| `C_IN1` 10 uF to `U1` VIN                    | 2.09 mm  | 1.57 mm | 5.7 mm                  |
| `C_BS` to `U1` BST                           | 2.35 mm  | 1.47 mm | 6.4 mm                  |
| `C_BS` to `U1` SW                            | 3.78 mm  | 1.62 mm | 9 mm                    |
| `C_VIN` to `U_IDEAL` anode                   | 2.24 mm  | 1.48 mm | 16.1 mm                 |
| `C_VCAP` to `U_IDEAL` VCAP                   | 1.80 mm  | 1.47 mm | 18.0 mm                 |
| `C_VDD1` to `U2` VDD                         | 2.55 mm  | 1.73 mm | 9.57 mm                 |
| `C_VDD2` to `U2` VDD                         | 3.29 mm  | 1.80 mm | 8.97 mm                 |
| `C_OUT1` to `L1` pad 2                       | 4.94 mm  | 2.28 mm | 7.11 mm                 |
| `C_OUT2` to `L1` pad 2                       | 6.13 mm  | 2.28 mm | 8.96 mm                 |
| `C_X1` to `Y1` pad 1                         | 2.54 mm  | 1.47 mm | 7.53 mm                 |
| `C_X2` to `Y1` pad 2                         | 2.24 mm  | 1.47 mm | 8.25 mm                 |
| `L1` to `U1` switch pin                      | 9.72 mm  | 2.38 mm | 9.7 mm                  |
| `Y1` to `U2` OSC_IN                          | 6.66 mm  | 1.80 mm | 6.7 mm                  |
| `D_FLY1` to `J_VALVE1` pin 2                 | 6.00 mm  | 3.70 mm | not stated              |
| `D_FLY2` to `J_VALVE2` pin 2                 | 6.03 mm  | 3.70 mm | 10.5 mm                 |
| `D_ESD_S1` to `J_SOIL1` pin 1                | 3.25 mm  | 2.45 mm | 4.7 to 5.5 mm           |
| `D_ESD_S2` to `J_SOIL2` pin 1                | 3.25 mm  | 2.45 mm | 4.7 to 5.5 mm           |
| `D_ESD_FL` to `J_FLOW` pin 2                 | 3.82 mm  | 3.35 mm | 4.7 to 5.5 mm           |
| `D_ESD_I2C` to `J_I2C` pin 3                 | 7.94 mm  | 2.45 mm | 5.7 mm                  |

Other measured values: `L1` pad 1 is 9.7 mm from the `U1` switch pin, so `BUCK_SW` is 17 mm long; `ID_VCAP` is 1.9 mm of track; `D_TVS_V` is 5 mm from `J_VALVE2` and 14 mm from `J_VALVE1`; `NRST` is 83 mm, `I2C_SCL` 70 mm and `FLOW_PULSE` 32 mm, all at 0.2 mm.

The floors are 1.5 mm for an 0603 capacitor next to a small IC and 2.5 to 3.7 mm for a part next to a through-hole connector, so the 1 mm asked for the buck input capacitors is below what the courtyards allow. `D_ESD_I2C` is the part furthest above its floor, and it is farther from its connector than before (7.9 mm against 2.5 mm; it was 5.7 mm): `J_I2C`, `Q_V2` and `R_G2` fill the space next to the connector, and the placement search found no closer legal spot.

### Checks

| Check                              | Result                               | Notes                                                                                         |
| ---------------------------------- | ------------------------------------ | --------------------------------------------------------------------------------------------- |
| KiCad DRC (10.0.8, --refill-zones) | 0 errors, 0 unconnected, 6 warnings | 6 `silk_over_copper`; run on the committed board with its `.kicad_dru` rules beside it |
| Synth build                        | `main` `26331a6e` (built with `cargo build --release --target x86_64-unknown-linux-musl -p synth-cli`), which places from the sidecar alone and includes #563 (schematic parity), #565 and #567 (pour clearance) | Board, Gerbers, fab files and schematics: `synth export-kicad --router kicad-routing-tools --kicad-routing-tools-repo <KiCadRoutingTools v0.24.2, ebc832a> --gerbers --drill --step --pnp --allow-unverified-parts` in `ghcr.io/absmach/synth-kicad-renderer:m2a-fix`, with a hand-written placement sidecar that pins every part (bottom-side test points included). `--allow-unverified-parts` is needed because the registry part `tps2553_sot23_6` on `main` has no reviewer, so the export is marked UNTRUSTED / NOT FOR FABRICATION until a person reviews it. The step that rewrites the model paths, hides reference labels and renders the images is a local script, not Synth. |
| KiCad ERC (10.0.8)                 | 0 errors, 0 unconnected, 0 warnings | none |
| KiCad schematic parity (10.0.8, --schematic-parity --refill-zones) | 0 errors, 17 warnings | All 17 are `net_conflict` on pads that the board leaves without a net while the schematic names them `unconnected-(...)`: the unused pins of `U2` (11), `J_SWD` (3), `U4` (2) and `U_I2C` (1). The schematic and the board come from the same build. |

### Limits that remain, with the facts

| Item | Fact |
| ---- | ---- |
| Buck input capacitors within about 1 mm | The courtyard floor of an 0603 next to `U1` is 1.48 mm (see Layout distances); `C_IN2` is at 1.82 mm. |
| ESD arrays at the connector pins | Floors are 2.45 mm for the soil and I2C connectors and 3.35 mm for `J_FLOW`; the soil arrays are at 3.25 mm and `J_FLOW` at 4.26 mm. `D_ESD_I2C` is at 7.94 mm. |
| Reviewer of registry parts | `tps2553_sot23_6` comes from `main` with an empty `reviewed_by`, and `mf_msmf160_24x` (`F1`, authored from the Bourns datasheet) has no reviewer; the export is marked UNTRUSTED / NOT FOR FABRICATION until a person reviews it. |
| Switch node and crystal | `L1` stays 9.72 mm from the `U1` switch pin (floor 2.38 mm): a search of the board for a free legal position (0.6 mm courtyard gap) found none within 40 mm, because the top side is 51.6 % full. `Y1` is 6.66 mm from `U2` OSC_IN (floor 1.80 mm) for the same reason; its load capacitors are 2.2 to 2.5 mm from it. `C_OUT1` and `C_OUT2` are 4.94 and 6.13 mm from `L1` against a 2.28 mm floor; the datasheet layout asks for them next to `L1`. |
| Reproducible build | Built on `main` `26331a6e`; the exact command is in the Checks section. The matrix row stays experimental because the route takes longer than the CI budget. |
| Packaging step | The step that rewrites the model paths, hides labels and renders the images is a local script. The layout scripts (`mindist.py`, `limits.py`, `optplace.py`) are in `reproduce/layout/`. |

### Design figures

| Area             | Item                       | Value                                                                                                                                                                                  | Basis                                      |
| ---------------- | -------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------ |
| Power            | Supply range               | 12 V +/-5 % (10.8 to 12.6 V)                                                                                                                                                           | Stated design assumption                   |
| Power            | Load budget                | 1.18 A at 12 V: two valves 1.0 A, buck input and flow sensor 0.18 A. 1.25 A at 13.0 V.                                                                                                 | Calculated                                 |
| Power            | Buck compensation          | None: the AP63203 has internal compensation and a 4 ms soft-start, so the compensation network, soft-start capacitor and enable divider of the MP2307 design are gone. | AP63203 datasheet DS41326 Rev. 2-2 |
| Power            | Ideal-diode capacitors     | `C_VCAP` 100 nF (at least 0.1 uF and 10 x the 2.09 nF Ciss of `Q1`); `C_VIN` 100 nF (at least 22 nF); `C_BULK` 100 uF (at least 100 nF)                                                | LM74700-Q1 and DMT6007LFG datasheets       |
| Power            | `Q1` conduction            | 10 mV drop and 12 mW at 1.18 A                                                                                                                                                         | Calculated from the 8.5 mOhm maximum       |
| Protection       | Surge                      | At most 14 A peak (10/1000 us), 75 % of the SMAJ13CA's 18.6 A rating                                                                                                                    | SMAJ13CA datasheet; calculated              |
| Protection       | Open-circuit surge covered | 21.5 V + 14 A x R_source: 35.5 V at 1 ohm, 49.5 V at 2 ohm                                                                                                                             | Calculated                                 |
| Protection       | TVS standoff               | 12.6 V is 0.4 V (3.2 %) below the 13.0 V standoff; leakage at most 1 uA there; breakdown 14.40 V minimum at 1 mA                                                                       | SMAJ13CA datasheet                          |
| Protection       | Clamp margin, `U1`         | At 21.5 V: 10.5 V below the AP63203 recommended 32 V input maximum; 13.5 V below its 35 V absolute maximum | Calculated; AP63203 datasheet |
| Protection       | Clamp margin, `U_IDEAL`    | At 21.5 V: 43.5 V below its 65 V maximum                                                                                                                                               | LM74700-Q1 datasheet; calculated           |
| Protection       | Clamp margin, `Q1`         | At 21.5 V: 38.5 V below its 60 V rating                                                                                                                                                | DMT6007LFG datasheet; calculated           |
| Protection       | Clamp margin, capacitors   | At 21.5 V: `C_BULK` is 13.5 V below its 35 V rating; `C_IN1` is 28.5 V below its 50 V rating and `C_IN2` 3.5 V below its 25 V rating                                                                                                                | `fab/bom.csv` ratings; calculated          |
| Protection       | Valve short circuit        | `Q_V1` and `Q_V2` are ZXMS6004DG self-protected switches: current limit 0.7 A minimum at 3 V drive (0.2 A above the 0.5 A coil), 1.7 A typical, then thermal shutdown (150 C minimum) with auto restart; drain-source short-circuit protection up to 36 V. A hard short is limited to about 1.7 A until `F1` (1.6 A hold at 23 C, 1.31 A at 40 C) trips. | ZXMS6004DGQ-13 datasheet DS40473 |
| Protection       | Flow input clamp           | `D_FCL` BAT54S behind `R_FS` 2.2 k: a 13 V push-pull output drives 4.2 mA into `+3V3` and the pin sits at 3.8 V at most; push-pull low reads 0.61 V (limit 0.96 V); open-collector high reads above VDD - 0.1 V. The earlier 3.3 V zener was dropped: its datasheet gives 3.1 to 3.5 V only at 5 mA. | BAT54S DS11005 and BZT52C3V3 DS18004 datasheets; calculated |
| Thermal          | Fuse derating              | `F1` holds 1.60 A at 23 C, 1.31 A at 40 C, 1.13 A at 50 C and 0.66 A at 85 C                                                                                                            | Bourns MF-MSMF160/24X datasheet                    |
| Thermal          | Ambient maximum            | 40 C: the 1.25 A load at 13.0 V is 95 % of the 1.31 A hold at 40 C; 2 A at 24 V or more does not exist in the 1812 PTC families read (MF-MSMF200 stops at 16 V)                                                                                                                         | Calculated                                 |
| Thermal          | Valve switch dissipation   | 0.15 W at 0.5 A (600 mohm maximum at 3 V drive), 16 K above ambient at the 106 C/W of the minimum-pad figure | ZXMS6004DGQ-13 datasheet; calculated |
| Valve drive      | Valve current              | Coil at most 0.5 A. The ZXMS6004DG (0.9 A continuous at 3 V drive) and the 1N5819HW (1 A) are above it. | ZXMS6004DGQ-13 datasheet; Diodes 1N5819HW datasheet |
| Valve drive      | Valve net width            | Net classes `PWR12_VALVE` (`+12V_VALVE`) and `PWR12_NODE` (`VALVE*_SW`, `BUCK_SW`) ask for 0.8 mm and 0.25 mm clearance. Measured on the board file: `+12V_VALVE` has 148 mm: 143 mm at 0.8 mm and 5 mm at 0.6 mm; `VALVE1_SW` is 30 mm and `VALVE2_SW` 29 mm, both all at 0.8 mm | Measured on the board file; Synth has no minimum-width setting for a net class |
| Sensing          | Soil probe formula         | With Vd = V(A) - V(B) in one phase, Rprobe = 20 k x Vd / (3.3 V - Vd). This cancels the drive level and the 10 k tolerances.                                                           | Calculated                                 |
| Sensing          | Soil probe range           | Vd is 0.157 V at 1 k and 3.0 V at 200 k                                                                                                                                                | Calculated                                 |
| Sensing          | Soil probe DC              | Both drive pins idle low or Hi-Z, so the probe sees no DC                                                                                                                              | Circuit in `irrigation_controller.synth`   |
| Clock            | LSE crystal load           | CL = C1 x C2 / (C1 + C2) + 5 pF stray. 4.3 pF capacitors give 7.15 pF against the crystal's 7 pF.                                                                                      | Calculated; FC-135 datasheet               |
| Clock            | LSE gm_crit                | gm_crit = 4 R1 (2 pi f)^2 (C0 + CL)^2 = 4 x 70 kOhm x (2.059e5 rad/s)^2 x (8.15 pF)^2 = 0.79 uA/V                                                                                      | Calculated; FC-135 typical ESR             |
| Clock            | LSE drive setting          | Gmcritmax is 0.5, 0.75, 1.7 and 2.7 uA/V for LSEDRV low, medium low, medium high and high. These include the safety margin, so firmware must set LSEDRV to medium high (1.7 uA/V).     | STM32G030 DS12991 Rev 6, Table 37          |
| Signal integrity | I2C bus capacitance        | 4.7 k pull-ups allow up to 251 pF at 100 kHz and 75 pF at 400 kHz                                                                                                                      | NXP UM10204 rise times; calculated         |

### Sourcing

| Item                  | Status           | Notes                                                                                            |
| --------------------- | ---------------- | ------------------------------------------------------------------------------------------------ |
| BOM parts             | 75 of 76 sourced, 1 consigned | 71 from LCSC; others from JLCPCB (2), DigiKey, Mouser and RS (1 each); `F1` has no LCSC listing and is consigned |
| Board features        | 20, no part      | `H1` to `H4` and the 16 test points                                                              |
| Hand-fitted parts     | 0                | None: `C_BULK`, `J_SWD` and `U4` are now JLCPCB-placeable parts                                  |
| Datasheets not opened | 6 lines          | `C_BULK`, `C_IN1`, `J_SWD`, `J1`, `U_I2C`, `D_FCL`: the datasheet is marked not opened or not found for the listed part |
| `L1` stock            | Not read         | Order number taken from the JLCPCB listing                                                       |

## Not verified by Synth

| Area                 | What is not verified                                                                                                                                                                        |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Return paths | The export lists 74 return-via advisories (`W-SYNTH-DRC-016`). |
| Valve rail protection | `D_TVS_V`, a second SMAJ13CA (21.5 V clamp at 18.6 A) on `+12V_VALVE`, 5 mm from `J_VALVE2` and 14 mm from `J_VALVE1`, clamps a transient that enters from a valve or flow cable; 21.5 V is below the 60 V clamp of the ZXMS6004DG and the 35 V absolute maximum of `U1`. The rail stays declared `protected` (net class `PWR12_VALVE`): a trial export without it failed `E-SYNTH-DRC-025` at `U1`/`Q1` pad `Q1.5` (0.288 mm against 0.300 mm), and no free legal spot for a second clamp within 14.3 mm of `J_VALVE1` exists, so the run to `J_VALVE1` is not clamped locally. The clamp was not tested with a surge generator; the long track to `J_VALVE1` is not clamped locally. |
| Valve rail clearance | `U1` (exposed pad to pin 2, 0.295 mm) and `Q1` have pad gaps under the 0.30 mm the unprotected rule asks for, so no placement can meet it. `VIN_12V_RAW`, the connector side before the fuse, stays unprotected at 0.30 mm clearance (net class `PWR12`). |
| Narrow tracks | `BUCK_SW` has 5.5 mm of its 17 mm at 0.2 mm, next to the switch pins. `NRST` is 83 mm, `I2C_SCL` 70 mm, `I2C_SDA` 94 mm and `FLOW_PULSE` 32 mm, all at 0.2 mm. Synth cannot hold a net to a minimum width or a length. |
| DFM | Synth's own DFM check lists 5 through-hole-to-SMD dangers (`J_SOIL1` to `D_ESD_S1` and `J_SOIL2` to `D_ESD_S2` at 2.035 mm, and three between `J_I2C` pins and `Q_V2` down to 1.725 mm, against the 2.1 mm minimum), 17 silk-to-hole and 22 silk-to-pad dangers. None has been run through JLCDFM. |
| Hardware             | No board has been built, powered or run with firmware. Every figure here is calculated from datasheets and listings.                                                                        |
| Valve current limit  | The datasheet gives the 0.7 A minimum current limit at 25 C only, so the margin over the 0.5 A coil at 85 C is not stated.                                                       |
| Valve current        | The 0.5 A coil current is a stated assumption, not a measurement.                                                                                                                           |
| Connectors           | `J1` is a 2.0 mm PH connector and the valves are 2.5 mm XH, so the supply cannot be plugged into a valve connector. `J_FLOW` is a 3-pin PH like the soil connectors, so it can be cross-mated; its pin order (pin 1 GND, pin 2 pulse, pin 3 supply) keeps 12 V off every soil signal pin and the soil electrodes off 12 V. Not tested with a real cable. |
| Surge                | The input protection holds only for a 12 V +/-5 % supply and a surge of at most 14 A peak (10/1000 us). The clamp is 10.5 V below the AP63203's 32 V recommended input.                       |
| Fuse derating        | The `F1` hold current derates with temperature, so the board is specified to 40 C ambient.                                                                                                  |
| Crystal stray        | The 5 pF stray capacitance is an assumption.                                                                                                                                                |
| Crystal ESR          | The gm_crit figure uses the crystal's typical 70 kOhm ESR, because its datasheet states no maximum.                                                                                         |
| Oscillator start-up  | No oscillator start-up has been measured.                                                                                                                                                   |
| Buck output          | The 31 uF derated output capacitance is an assumption, not a measurement.                                                                                                                   |
| I2C speed            | The bus is specified for 100 kHz. 400 kHz holds only while the breakout and its cable add no more than 75 pF.                                                                               |
| Fabrication checks   | No JLCPCB DFM, BOM-matching or quote run is recorded for this package.                                                                                                                      |
| Independent sign-off | The independent PCB review required by #39 is still open.                                                                                                                                   |
