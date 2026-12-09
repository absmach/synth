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
identical connectivity, the antenna sits on a tab at the board edge with no
copper past it but its feed, and the 50 ohm width is computed from JLC's
published JLC04161H-3313 stackup and is the width the exported net class and
every routed feed track use. Nothing has been fabricated, powered or
RF-measured, the antenna match is the datasheet's evaluation-board start
point and needs VNA tuning (`C_AM2` stays DNP until then), and the RF, USB
and fabrication review gates are open. Every populated part has a sourced,
reviewed MPN, and the component review is signed off by rodneyosodo
(QUALIFICATION.md, Parts). `qualification.json` keeps `qualified: false`.
Do not order this revision as a qualified design.

Prompt to reproduce: [`PROMPT.md`](PROMPT.md). Measurements, calculations and
the per-part datasheet review: [`QUALIFICATION.md`](QUALIFICATION.md).

## The board

| Group | Parts |
| --- | --- |
| USB-C input | `J1` HRO TYPE-C-31-M-12, `R_CC1`/`R_CC2` 5.1k, `D_ESD` TPD4E05U06 (0.5 pF) on D+/D-/CC1/CC2, `C_VBUS` 10 uF |
| 3.3 V rail | `U_LDO` LP5907MFX-3.3 with 1 uF in/out; `L_FB1` BLM18AG601 feeds `VDD_NRF` |
| MCU | `U1` nRF52840-QIAA; VDD, VDDH and DCCH tied (config 3); Nordic's decoupling set at the balls; `C_NRF_VBUS` 4.7 uF |
| Clock | `X1` ABM11W 32 MHz (CL 8 pF) on XC1/XC2, `C_XTAL1`/`C_XTAL2` 12 pF C0G (Murata GJM1555C1H120JB01D) |
| RF | `C_RF1` 0.8 pF, `L_RF1` 4.7 nH, `C_RF2` 0.5 pF (Nordic match); `C_AM1` 0.8 pF, `L_AM1` 5.6 nH, `C_AM2` DNP (antenna pi); `E1` 2450AT43F0100E. Murata GJM C0G caps and LQG15HS +/-0.1 nH inductors, MPNs in QUALIFICATION.md |
| Sensor | `U2` BME280 at I2C 0x76 on P0.06 (SDA) / P0.08 (SCL), 4.7k pull-ups |
| Debug | `J_SWD` 1x5: VTref, SWDIO, SWDCLK, GND, nRESET (P0.18); `SW_RESET`, `R_RESET` 10k, `C_RESET` 100 nF |

## Layout

| Item | Value |
| --- | --- |
| Outline | 44.5 x 49 mm main body plus a 10 x 10 mm antenna tab (54.5 x 49 mm overall), drawn by the placement sidecar; 4 copper layers, `jlc-filled-via` profile (`requires via_in_pad`) |
| Stackup | JLC04161H-3313: 0.035 / 0.0994 mm 3313 prepreg er 4.1 / 0.0152 / 1.265 mm core er 4.6 / 0.0152 / 0.0994 mm prepreg er 4.1 / 0.035 mm |
| RF feed | `RF50` class, `impedance 50ohm` on F.Cu; width 0.1491 mm derived from the stackup, written to the `.kicad_pro` class and used by all three feed nets |
| Antenna keepout | `E1` on the tab at the board edge. Rule areas exported: In1/In2/B.Cu circle r 13 mm refusing everything; F.Cu circle refusing pour and every net but `ANT_FEED`. Ground stops 1.10 mm from the land (Johanson asks 1.0 mm) |
| Placement | `ble_node.placement.layout.toml` pins U1, the RF chain in line with the ANT ball, and the decoupling caps and crystal at their balls |
| Routing | KiCadRoutingTools `ebc832a`; five vias in pads (U1 D23, AC5, AC13; U2 pad 2; X1 pad 3) need filled, capped vias |
| Fab package | `fab/gerbers.zip` (Gerbers and drill), `fab/bom.csv`, `fab/cpl.csv` |
| 3D | `models/ble_node.step`; board model paths use `${KICAD10_3DMODEL_DIR}` |
| Images | `images/top.png`, `images/bottom.png`, `images/angled.png`, `images/schematic.pdf` / `.png` |

## Checks

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | 0 errors, 17 warnings, all dispositioned | `reports/ble_node.validate.txt`, QUALIFICATION.md |
| KiCad DRC, all severities, zones refilled | 0 errors, 0 unconnected, 3 warnings (U2's stock silk over copper) | `reports/ble_node.kicad-drc.json` |
| Schematic/board connectivity | identical: every pad on the same net in both | QUALIFICATION.md; parity items are names and fields only |
| KiCad ERC | 0 errors, 2 warnings | `reports/ble_node.kicad-erc.json` |
| Board reopens in KiCad 10.0.8 | yes, 39 footprints | `pcbnew.LoadBoard` |
| Synth release gate | `production_status: production`, `release_ready: true`, no overrides (router and export gates only, see its `gate_scope`; not a fabrication approval) | `reports/release.json` |
| Qualification matrix | `ble-node` row runs and passes at KiCadRoutingTools `ebc832a` | `qualification/matrix.toml` |
| Component review | passed, signed off by rodneyosodo 2026-12-07 | QUALIFICATION.md, Parts |
| RF, fabrication, USB reviews | **open** | QUALIFICATION.md |

## Not verified

- Antenna match, radiated performance, harmonics or any RF compliance. The
  pi values are the evaluation-board values and must be re-tuned on this PCB.
- Fabrication: no JLC quote yet confirms 4-layer filled, capped vias (POFV)
  or the JLC04161H-3313 stackup with impedance control; the 50 ohm width
  depends on the stackup.
- Parts: `C_AM2` (antenna pi shunt) stays DNP until VNA tuning sets its
  value; then it needs a C0G part like `C_AM1`.
- Firmware, bring-up, current consumption, USB enumeration, sensor accuracy.
