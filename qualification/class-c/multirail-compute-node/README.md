# Multi-rail compute node with USB-C and a 5 to 12 V input (Class C, not a case-4 pass)

An STM32F103C8 microcontroller with a 128 Mbit SPI flash and a USB-C receptacle, on a four-layer board of 47.0 x 47.0 mm. It is powered from a 5 to 12 V DC header or from USB VBUS. A 4 A buck converter, three linear rails, a load switch that sequences them and an expansion header complete the board.

It answers #331 under #40: a board whose thermal paths, assembly access and DFM limits are declared and visible in the exported output, made by an agent driving `synth mcp`. It does not claim a case-4 pass. The items in "Not verified by Synth" are open.

The prompt to reproduce the board is in [`PROMPT.md`](PROMPT.md), written from the finished board. The prompts the agent ran are in the history at `72b6f250`.

## The board

### Parts

| Group                | Parts                                                                                                                                                                                                                                                                                                                                                                                      |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| DC input (5 to 12 V) | `J2` 1x2 header; `F1` Bourns MF-MSMF110/16-2 (1.1 A hold, 16 V); `D1` Littelfuse SMAJ15A TVS; `D2` Vishay SS36 Schottky reverse-blocking diode (60 V, 0.75 V at 3 A)                                                                                                                                                                                                                       |
| USB input            | `J1` Korean Hroparts TYPE-C-31-M-12 receptacle, flush on the left edge, 5 V only (D+ and D- go to the MCU); `R11` and `R12` 5.1 k CC pull-downs; `F2` Bourns MF-MSMF110/16-2; `D3` Nexperia PTVS6V0S1UR; `D4` Vishay SS36 Schottky ORs VBUS into the buck input (60 V, 3 A, 0.75 V at 3 A); `D5` and `D6` Nexperia PESD5V0S1BA on D+ and D-; `D11` and `D12` the same part on CC1 and CC2; `C30` |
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
| Stackup                 | 1.59 mm total (board file); `manufacturer "jlc-filled-via"` with `requires via_in_pad` (resin-filled, capped vias for the exposed-pad vias); JLCPCB 7628 stack, 1.065 mm core |
| Parts in the BOM        | 87 lines: 73 parts and 14 board features (test points, mounting holes and fiducials) |
| Parts placed in the CPL | 76: 73 parts and the three fiducials |
| Nets                    | 42, all routed                                                                                                                                                                |
| Track segments          | 471 |
| Vias                    | 128: 126 at 0.46/0.2 mm and 2 at 0.6/0.3 mm |
| Track length            | 1216.8 mm |
| Zones and planes        | `GND` poured on all four layers; the rails are tracks, not planes; `hot_buck` keepout rule area on `U1`; screw-head keepout zones on `H1` and `H2`                            |
| Fab package             | `fab/gerbers.zip` (16 files), `fab/bom.csv`, `fab/cpl.csv`; every file is in `SHA256SUMS`                                                                                     |
| 3D models               | Every part that KiCad's 3D library has a model for uses that model, through `${KICAD10_3DMODEL_DIR}`. `models/` holds the two STEP files the library lacks (`Fuse_1812_4532Metric.step`, a simplified body, and the HRO `USB_C_Receptacle_HRO_TYPE-C-31-M-12.step`) and the board model `multirail_compute_node.step`. The board file reaches them by `${KIPRJMOD}/../models/`. The USB-C STEP is the supplied HRO TYPE-C-31-M-12 model with its placement edited: its front face is flush with the board edge and its body sits on the board (the 1.605 mm height offset was removed), so the four shield legs go 1.0 mm into their holes. |
| Schematic               | `images/schematic.pdf`: vector pages, one per sheet, plotted by `kicad-cli sch export pdf`. |

### Checks

| Check                              | Result                               | Notes                                                                                                 |
| ---------------------------------- | ------------------------------------ | ----------------------------------------------------------------------------------------------------- |
| KiCad DRC (10.0.8, --refill-zones) | 0 errors, 8 warnings, 0 unconnected  | 3 `lib_footprint_mismatch`, 4 `silk_over_copper` and 1 `silk_overlap` |
| KiCad ERC (10.0.8)                 | 0 errors, 65 warnings, 0 unconnected | 64 `lib_symbol_issues`, 1 `lib_symbol_mismatch`                                          |
| Gerbers                            | Plotted from refilled zones          | Plotted by `kicad-cli` from the refilled zones of the committed board, after the reference labels were hidden |
| Silkscreen reference labels        | Hidden except `U1` to `U7`, `J1` to `J4`, `SW1` and `Y1` | The other labels are hidden in the board file (`hide yes`), as in the DIN-rail board |
| Courtyard fill                     | 50.9 % on the top | Courtyard bounding boxes of the 76 top parts (1124 mm2) over the 47 x 47 mm board; 54.0 % if the two mounting-hole keepout courtyards (70 mm2) are counted. Synth's own fill metric was not re-run |
| Synth build                        | PR [#545](https://github.com/absmach/synth/pull/545) `a81ec372` | Board, Gerbers and fab files: that build with a hand-written placement sidecar (every part pinned) and KiCadRoutingTools v0.24.2; a plain `main` build has not been run on this sidecar. Schematic: a build with `42ac97e5` reverted ([#539](https://github.com/absmach/synth/issues/539)). The router's first attempt was accepted. |
| `synth validate`                   | 0 errors, 40 warnings                | 17 are schematic-layout findings: 9 `E-SYNTH-SCHEM-003`, 7 `E-SYNTH-SCHEM-001`, 1 `E-SYNTH-SCHEM-004` |
| Schematic-layout findings          | Accepted as a group                  | They concern the drawing of the generated schematic, not the netlist or the board                     |
| `synth validate` warning count     | Varies                               | The count changes with the Synth version                                                              |

### Layout distances

Distances are measured on the board file (pad centre to pad centre, track length by net). Each row lists the value before the review fixes in brackets.

| Item                                  | Measured                                   | Notes                                                       |
| ------------------------------------- | ------------------------------------------ | ----------------------------------------------------------- |
| `C3` 220 nF to `U1` VIN / GND         | 2.5 mm / 4.7 mm (7.1 / 7.1 mm)             | `C1` 5.0 mm and `C2` 4.0 mm from VIN; none is within 1.5 mm |
| `C6` bootstrap to `U1` BOOT / SW      | 2.4 mm / 2.4 mm (9.3 mm)                   | `SW` net 4.9 mm; `C7` to VCC 2.7 mm (5.5 mm)                |
| `R2` / `R3` to `U1` FB                | 2.1 mm / 3.8 mm (9.7 / 6.5 mm)             | FB track 4.4 mm on `F.Cu`, no vias (11.9 mm, 3 vias)        |
| Non-GND copper on `In1.Cu`            | 0 mm (217 mm)                              | `PWR`, `PWR_LOW` and `SIG_SLOW` exclude `In1.Cu`            |
| `U6` 100 nF caps to the VDD pins      | 2.4, 2.4, 3.9 and 4.0 mm                   | Not within the 2 mm asked for                               |
| `Y1` to `XIN` / `XOUT` pins           | 4.2 mm / 6.3 mm; tracks 6.0 / 8.1 mm       | (24.5 / 12.9 mm); not matched                               |
| `C28` NRST filter to the NRST pin     | 3.7 mm (16.3 mm)                           | NRST net is 54 mm (three layers)                            |
| USB ESD `D5` / `D6` to `J1`           | 3.4 mm / 2.6 mm (8.3 / 6.7 mm)             | CC clamps `D11` / `D12` 4.7 / 2.6 mm                        |

All ESD and bypass distances above are limited by the part courtyards: Synth keeps a courtyard gap between neighbours, so a part cannot sit closer than about 2 mm to the courtyard of an LQFP or SOIC.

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
| Power            | USB-only LDO margin      | The LP5907 needs 3.55 V (250 mV dropout at 250 mA); margin 61 mV                                                                                                     | TI LP5907 datasheet; calculated                                                    |
| Power            | Power good               | `PG_3V6` goes to `PA0` of `U6`, pulled up by `R1` 10 k to `V3V3` (0.33 mA when low)                                                                                  | Calculated                                                                         |
| Thermal          | Method                   | Tj = TA + P x RthetaJA, with the datasheet JEDEC RthetaJA; rails run from the 3.611 V buck output; current limit is the load at which Tj reaches 125 C               | Calculated                                                                         |
| Thermal          | `U2` LP5907 3.3 V        | Drop 0.311 V; 78 mW at 250 mA, +15 K; not limiting                                                                                                                   | TI LP5907 datasheet, RthetaJA 193.4 C/W (DBV)                                      |
| Thermal          | `U3` AP2112K-1.8         | Drop 1.811 V; 1.09 W at 600 mA, beyond 125 C; limit 0.23 A at 50 C, 0.12 A at 85 C                                                                                   | Diodes AP2112 datasheet, RthetaJA 184 C/W (SOT-25)                                 |
| Thermal          | `U4` TLV70012 1.2 V      | Drop 2.411 V; 482 mW at 200 mA, beyond 125 C; limit 0.118 A at 50 C, 0.063 A at 85 C                                                                                 | TI TLV700 datasheet, RthetaJA 262.8 C/W (DDC)                                      |
| Thermal          | `U5` TPS22918            | Loss 53 mohm x I^2; 53 mW at 1 A, +9.7 K; not limiting                                                                                                               | TI TPS22918 datasheet, RthetaJA 183.2 C/W (DBV)                                    |
| Thermal          | External load on `J4`    | The 1.8 V and 1.2 V limits above are the currents an external load on `J4` may draw                                                                                  | Calculated                                                                         |
| Thermal          | `U1` thermal vias        | Exposed pad 2.41 x 3.1 mm (`GND`) carries six 0.46/0.2 mm vias at 1.2 mm pitch, as `[[vias]]` entries of the placement sidecar; Synth has no thermal-array statement | Measured on the board file; TI LMR33640 datasheet, section 9.5.1.1, asks for 4 x 3 |
| Thermal          | `hot_buck` keepout       | 5 mm ring anchored on `U1`, exported as a rule area; its `allow` list holds the buck nets plus `GND`, `V3V3` and `V3V6`, so it is not a copper-free ring                     | .synth source; measured on the board file                                          |
| Signal integrity | USB pair                 | Full speed only; D+ 47.1 mm (40.2 mm on `F.Cu`) and D- 38.4 mm (16.3 mm on `F.Cu`), the rest on `B.Cu`; the lines are not length-matched | Measured on the board file |
| Signal integrity | USB skew                 | The 8.5 mm difference is about 47 ps against a 4 ns minimum edge; the `USB` class declares `edge_rate medium`; no `diff_pair` is declared | Measured on the board file; 5.5 ps/mm |
| Signal integrity | Net classes              | `PWR` 0.6 mm (about 1.6 A), `PWR_LOW` 0.3 mm (about 1.0 A), `GNDC` 0.4 mm, `BUCK_SW` 0.6 mm on `F.Cu`, signals 0.2 mm                                                | IPC-2221, 10 K rise; .synth source                                                 |
| Signal integrity | Return vias              | `XTAL` is locked to `F.Cu`; `SPI` may use `F.Cu`, `In2.Cu` and `B.Cu`; `USB` may use `F.Cu` and `B.Cu`. Synth lists 44 layer changes without a return via within 0.8 mm as advisories (`W-SYNTH-DRC-016`)                                                                                             | .synth source                                                                      |
| Assembly         | Connectors on their edges | `J1` (USB-C) courtyard 0.05 mm and `J3` 0.73 mm from Edge.Cuts; the receptacle's mating face is flush with the edge | Measured on the board file |
| Assembly         | Headers inboard          | `J4` 2.73 mm and `J2` 2.73 mm from the edge | Measured on the board file |
| Assembly         | Other parts              | The nearest part courtyards are `C1`, 0.74 mm, and `R11`, 0.79 mm, from the edge; the LEDs are 2.47 mm (`D7`) and 3.19 mm (`D8` to `D10`) from it | Measured on the board file |
| Assembly         | Through-hole to SMD pad  | At least 1.24 mm (`J1` shield pad to `F2` pad 2), under the JLCPCB rule of 2.1 mm; Synth's DFM check lists 31 such pairs | Measured on the board file |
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
| Junction temperature of `U1` | Not estimated, because the efficiency curve of the buck was not read.                                      |
| Buck output from USB         | The current `U1` can deliver at 3.79 V is not stated, because its efficiency curve was not read.           |
| Thermal array                | The six vias (2 x 3) are below the 4 x 3 TI recommends.                                                    |
| Thermal array in the source  | The six vias are in the placement sidecar, not a Synth statement. No copper area per hot part is declared. |
| Courtyard fill               | 50.9 % by courtyard bounding box of the parts (54.0 % with the mounting-hole keepouts), above the Class C target of 30 %; Synth's own fill metric was not re-run. |
| Unused rails                 | The 1.8 V and 1.2 V rails carry no load on the board.                                                      |
| Low-rail limits              | `U3` and `U4` exceed 125 C at their rated current; see the thermal rows in Design figures.                 |
| Via rings                    | A 0.20 mm annular ring is not met by the 0.46/0.2 mm vias. |
| JLCPCB reports               | No JLCPCB DFM or BOM-matching run is recorded for this package. Synth's own DFM check lists 11 through-hole-to-SMD, 23 silk-to-hole, 13 silk-to-pad and 15 solder-mask-opening dangers. |
| Fiducial keepout             | `FID1` to `FID3` are placed, but Synth has no copper-free keepout for a fiducial. The nearest via is 3.2 mm from a fiducial centre, so a 2 mm keepout holds on this board by measurement, not by a rule. |
| `hot_buck` keepout           | The `allow` list gained `VIN_RAW` (the 12 V input before the reverse diode) and `V3V3` (the pull-up `R1` on the power-good pin). With the parts this close, those nets have to pass inside the 5 mm ring. |
| Green LED                    | `D8` changed from `led_green_0603` (now obsolete in the registry) to the reviewed `ltst_c190kgkt`, a yellow-green (574 nm) part. Its current at 3.3 V through `R6` was not re-calculated. |
| USB ESD capacitance          | The junction capacitance of the PESD5V0S1BA on D+ and D- was not read.                                     |
| Stock                        | The stock is not firm.                                                                                     |
| Independent sign-off         | The independent PCB review required by #40 is still open.                                                  |
