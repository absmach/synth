# I2C Sensor Node (Class A)

A USB-C powered STM32G030 sensor node with a BME680 environmental sensor,
a 24LC256 EEPROM, an AMS1117-3.3 regulator, SWD debug and a JST-XH 5 V
input. A CH340C bridge gives a USB serial console.

**Status: engineering draft, not qualified.** The source validates, the
committed board is the routed board, and the KiCad DRC has **0 violations and
0 unconnected items**. KiCad ERC has **0 errors and 2 warnings**, both
dispositioned in [`reports/erc_dispositions.md`](reports/erc_dispositions.md).
The board is **not fabricated, assembled or qualified**. `qualified` stays
`false` in [`qualification.json`](qualification.json).

## Why four layers

The earlier Class A package on `main` is a two-layer board: 57 parts on
8.4 x 5 cm, with no USB. This revision carries 87 parts on 44.59 x 90.10 mm
(40.2 cm², against 42 cm²). The 30 added parts are the USB-C receptacle, the
CH340C bridge with its protection and the BOOT0 hold-low, and their passives
and LEDs. The prompt also asks for every connector on an edge and a compact
board. With USB-C and JST on one edge, the TSSOP-20 MCU and the USB-C escapes
need more than two signal layers at this density, so the board is routed on
four.

What the extra layers demonstrate is **multi-layer signal routing of a dense
mixed board**: KiCadRoutingTools routing 51 nets across four copper layers,
with Synth's DRC and connectivity gates passing. Measured on the committed
board:

| Layer | Track | Nets |
| --- | --- | --- |
| F.Cu | 810 mm | 51 |
| In1.Cu | 620 mm | 29 |
| In2.Cu | 548 mm | 24 |
| B.Cu | 515 mm | 18 |

GND is poured on all four layers, but **neither inner layer is a dedicated
reference plane**: both carry signals. That is why `export/evidence.json`
lists return-path advisories (track with no reference copper under it) on
power-entry traces. This board does not
demonstrate a plane stackup or controlled impedance. A board that needs those
(USB high speed, RF) should declare a stackup with a solid inner GND layer.
The full-speed USB here (12 Mbit/s) does not.

## Scope: USB-C and CH340C stay

An earlier revision's prompt asked for a board without USB: no USB-C, no
CH340C, programming through SWD only (review comment
https://github.com/absmach/synth/pull/386#issuecomment-6657520075). This
revision's prompt, [`agent-run/prompt.md`](agent-run/prompt.md), replaces it:
it keeps the USB-C powered design and the CH340C serial bridge. So `J2` (USB-C),
`U4` (CH340C), `Q1` (the BOOT0 hold-low) and the USB protection are part of the
design, not leftovers. SWD on `J4` is still the programming path. The CH340C
gives a serial console.

## Layout

| Item | Value |
| --- | --- |
| Board | 44.59 × 90.10 mm, 4 copper layers (F.Cu, In1.Cu, In2.Cu, B.Cu) |
| Parts | 87 (74 SMT placements + 13 mechanical) |
| Routing | 847 track segments, 257 vias, 51 connected nets, 0 open nets |
| USB-C | `J2` courtyard is 0.255 mm from the left edge, the same as `J1`; the mating face points out of the board |
| Other connectors | `J3` 0.455 mm from the right edge, `J5` 0.005 mm from the top edge, `J4` 0.005 mm from the bottom edge |
| Silkscreen | 20 notable references (`J*`, `U*`, `SW1`, `TP1`–`TP9`); 67 passive references are hidden by the package's `user-registry` |
| 3D | 87/87 footprints resolve to a model file; four fallback models are committed under `models/` |

The board is a single tall PCB. Making it shorter would move the USB-C
receptacle away from the edge or force the TSSOP-20/USB-C escapes onto fewer
signal layers; the current placement is the compact arrangement that releases
with the router and DRC gates. The `GNDC` class uses 0.17 mm clearance (JLCPCB
standard supports 0.1 mm) so the ground-stitching via beside `J5` pad 1 is
legal at the compact placement.

## 3D models

`kicad/i2c_sensor_node.kicad_pcb` points at `${KICAD10_3DMODEL_DIR}` for
models KiCad ships and at `${KIPRJMOD}/../models/` for four files the installed
KiCad 3D package does not contain:

| Board footprint model | Committed file | Source |
| --- | --- | --- |
| `Fuse_1812_4532Metric.step` | `models/Fuse_1812_4532Metric.step` | KiCad's stock 1812 (4532 metric) chip body, the same package outline |
| `USB_C_Receptacle_HRO_TYPE-C-31-M-12.step` | `models/USB_C_Receptacle_HRO_TYPE-C-31-M-12.step` | nearest stock USB-C receptacle body |
| `TestPoint_Pad_D1.5mm.step` | `models/TestPoint_Pad_D1.5mm.step` | stock compact test-point body |
| `MountingHole_2.5mm.step` | `models/MountingHole_2.5mm.step` | stock M2.5 mounting body |

[`models/patch_models.py`](models/patch_models.py) applies those paths after
an export and fails if any footprint has no resolvable model.
[`models/i2c_sensor_node.step`](models/i2c_sensor_node.step) is the board STEP
exported from the committed KiCad board with those models substituted.

## Silkscreen

The package user registry sets `label_hidden = true` on the generic passives,
diodes, LEDs, fuses, the MOSFET and the mounting holes. Connectors, ICs, the
reset switch and the test points keep their reference designators. The library
footprint artwork (pin-1 marks, connector outlines) is unchanged. The exported
board has 20 visible references and 67 hidden ones.

## Checks

| Check | Result | Evidence |
| --- | --- | --- |
| `synth validate` | clean (no errors) | `i2c_sensor_node.synth` |
| Synth route/release | `routed`, 0 open nets, 0 vias-in-pad, `VERDICT READY` | `export/i2c_sensor_node.quality.json`, `export/evidence.json` |
| KiCad PCB DRC (`--refill-zones --schematic-parity`, library tables configured) | 0 violations, 0 unconnected, 13 parity warnings dispositioned | `reports/kicad_drc.json`, `reports/drc_dispositions.md` |
| KiCad ERC (`--severity-all`) | 0 errors, 2 warnings dispositioned | `reports/kicad_erc.json`, `reports/erc_dispositions.md` |
| Fab BOM/CPL reconciliation | 87 BOM rows; 74 matched in CPL; 13 mechanical; 0 unmatched | `reports/bom_reconciliation.csv` |
| 3D model coverage | 87/87 resolve | `models/patch_models.py` |

The earlier 55 `lib_footprint_mismatch` warnings were an environment artifact:
the old `fp-lib-table` pointed at `/app/extensions/Library/footprints`. The
committed table now uses `${KICAD10_FOOTPRINT_DIR}`, and the same DRC reports
no footprint-library issues.

## Fabrication

`fab/` contains `gerbers.zip` (Gerber + Excellon drill + drill map), `cpl.csv`
(74 SMT placements), `bom.csv` (one orderable line per reference) and their
SHA-256 sums. Every assembled part has a reviewed MPN/LCSC identity; the USB-C
CC resistors `R1` and `R2` are UNI-ROYAL 0603WAF5101T5E (LCSC C23186,
5.1 kΩ ±1 %), inside the ±20 % Rd tolerance USB Type-C requires.
The package is a fabrication *draft*, not an approved order.

## Reproduce

See [`PROVENANCE.md`](PROVENANCE.md). The prompts and MCP export trace are in
[`agent-run/`](agent-run/). The short form:

```sh
export SYNTH_USER_REGISTRY_DIR="$PWD/user-registry"
synth validate i2c_sensor_node.synth
python3 agent-run/tools/mcp_export.py "$PWD" /path/to/synth "$PWD/export" \
  "$PWD/agent-run/mcp-final-export/export-1.trace.json"
python3 models/patch_models.py kicad/i2c_sensor_node.kicad_pcb
python3 agent-run/tools/patch_v3_pin.py kicad/i2c_sensor_node.kicad_sym \
  kicad/i2c_sensor_node.kicad_sch
bash agent-run/tools/fab_package.sh "$PWD"
```
