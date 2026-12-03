# BLE Environment Node (Class B, #365)

A 4-layer BLE environment node: an nRF52840 (aQFN-73) wired to Nordic's
reference circuit configuration 3 (VDD from an external regulator, both DC/DC
converters off, USB on), a 32 MHz crystal,
a single-ended 2.4 GHz feed to a Johanson 2450AT43F0100 chip antenna on a
50 ohm line, USB-C 5 V input with an LP5907-3.3 LDO, a BME280
temperature/humidity/pressure sensor on I2C, and a 5-pin SWD header with a
reset button.

**Status: engineering draft, not qualified.** The exported board routes with
KiCad DRC 0 errors and 0 unconnected items, the schematic and the board carry
identical connectivity, and the 50 ohm width is computed from the stackup and
is the width the exported net class and every routed feed track use. Nothing
has been fabricated, powered or RF-measured, the antenna match is the
datasheet's evaluation-board start point and needs VNA tuning, and every
human review gate is open. `qualification.json` keeps `qualified: false`.
Do not order this revision as a qualified design.

Prompt to reproduce: [`PROMPT.md`](PROMPT.md). Measurements, calculations and
the per-part datasheet review: [`QUALIFICATION.md`](QUALIFICATION.md).

## The board

| Group | Parts |
| --- | --- |
| USB-C input | `J1` HRO TYPE-C-31-M-12, `R_CC1`/`R_CC2` 5.1k, `D_ESD_DP`/`D_ESD_DN` PESD5V0S1BA on D+/D-, `C_VBUS` 10 uF |
| 3.3 V rail | `U_LDO` LP5907MFX-3.3 with 1 uF in/out; `L_FB1` BLM18AG601 feeds `VDD_NRF` |
| MCU | `U1` nRF52840-QIAA; VDD, VDDH and DCCH tied (config 3); Nordic's decoupling set at the balls; `C_NRF_VBUS` 4.7 uF |
| Clock | `X1` ABM11W 32 MHz (CL 8 pF) on XC1/XC2, `C_XTAL1`/`C_XTAL2` 12 pF |
| RF | `C_RF1` 0.8 pF, `L_RF1` 4.7 nH, `C_RF2` 0.5 pF (Nordic match); `C_AM1` 0.8 pF, `L_AM1` 5.6 nH, `C_AM2` DNP (antenna pi); `E1` 2450AT43F0100E |
| Sensor | `U2` BME280 at I2C 0x76 on P0.06 (SDA) / P0.08 (SCL), 4.7k pull-ups |
| Debug | `J_SWD` 1x5: VTref, SWDIO, SWDCLK, GND, nRESET (P0.18); `SW_RESET`, `R_RESET` 10k, `C_RESET` 100 nF |

## Layout

| Item | Value |
| --- | --- |
| Outline | 59.1 x 49.1 mm, 4 copper layers, `jlc-filled-via` profile (`requires via_in_pad`) |
| Stackup | 0.035 / 0.1 mm FR4 er 4.3 / 0.035 / 1.0 mm FR4 er 4.4 / 0.035 / 0.1 mm FR4 er 4.3 / 0.035 mm |
| RF feed | `RF50` class, `impedance 50ohm` on F.Cu; width 0.1456 mm derived from the stackup, written to the `.kicad_pro` class and used by all three feed nets |
| Antenna keepout | Rule areas exported: In1/In2/B.Cu circle r 4 mm on `E1`; F.Cu circle r 4 mm 1.5 mm past `E1` so the feed reaches pad 1 |
| Placement | `ble_node.placement.layout.toml` pins U1, the RF chain in line with the ANT ball, and the decoupling caps and crystal at their balls |
| Routing | KiCadRoutingTools; U1's inner-ring ball (nRESET, AC13) leaves through a 0.46/0.2 mm filled via in the ball |
| Fab package | `fab/gerbers.zip` (Gerbers and drill), `fab/bom.csv`, `fab/cpl.csv` |
| 3D | `models/ble_node.step`; board model paths use `${KICAD10_3DMODEL_DIR}` |
| Images | `images/top.png`, `images/bottom.png`, `images/angled.png`, `images/schematic.pdf` / `.png` |

## Checks

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | 0 errors, 21 warnings, all dispositioned | `reports/ble_node.validate.txt`, QUALIFICATION.md |
| KiCad DRC, all severities, zones refilled | 0 errors, 0 unconnected, 3 warnings (silk clipped by mask on U2) | `reports/ble_node.kicad-drc.json` |
| Schematic/board connectivity | identical: every pad on the same net in both | QUALIFICATION.md; parity items are names and fields only |
| KiCad ERC | 0 errors, 1 warning | `reports/ble_node.kicad-erc.json` |
| Board reopens in KiCad 10.0.8 | yes, 40 footprints | `pcbnew.LoadBoard` |
| Synth release gate | `production_status: production` (router and export gates only, see its `gate_scope`) | `reports/release.json` |
| RF, fabrication, component, USB reviews | **open** | QUALIFICATION.md |

## Not verified

- Antenna match, radiated performance, harmonics or any RF compliance. The
  pi values are the evaluation-board values and must be re-tuned on this PCB.
- Fabrication: JLCPCB has not confirmed the filled via-in-pad process or the
  stackup's 0.1 mm prepreg; the 50 ohm width depends on it.
- Assembly: generic passives carry no MPN (see QUALIFICATION.md).
- Firmware, bring-up, current consumption, USB enumeration, sensor accuracy.
