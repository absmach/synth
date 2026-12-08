# I2C Sensor Node (Class A)

A USB-C powered STM32G030 sensor node with a BME680 environmental sensor,
a 24LC256 EEPROM, an AMS1117-3.3 regulator, SWD debug and a JST-XH 5 V
input. A CH340C bridge gives a USB serial console.

The board answers the Class A I2C sensor-node case of the qualification set:
a small mixed power, MCU, USB and I2C design, taken from a prompt to a routed,
fabrication-ready KiCad board through Synth's MCP server. It claims only what
the tables below show from the board files, the KiCad checks, the JLCPCB
upload and the cited datasheets. No figure is measured on hardware: the board
has not been built. [Review against the rubric](#review-against-the-rubric)
marks every row of `qualification/RUBRIC.md`, and
[Not verified](#not-verified) lists what this package does not prove.

| Result | Value |
| --- | --- |
| Synth release verdict | `READY` (`export/evidence.json`): 0 open nets, 0 DRC errors, 0 vias in pads |
| KiCad DRC (10.0.8, `--refill-zones --schematic-parity`) | 0 violations, 0 unconnected; 13 schematic-parity warnings, each dispositioned |
| KiCad ERC (10.0.8) | 0 errors; 2 warnings, each dispositioned |
| BOM and CPL | 87 BOM rows: 74 placed, 13 mechanical, 0 unmatched, 0 unsourced; the CPL is corrected for JLCPCB's rotations and origins |
| JLCPCB DFM (JLCDFM, 2026-12-08, no order) | 4-layer board detected; every danger finding inside JLCPCB's published limits (order in green mask); 74/74 parts matched; every part on its pads in the placement preview ([`dfm/`](dfm/README.md)) |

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
| Synth DFM (`jlcpcb`, 4 layers) | 15 mask slivers at exactly the 0.100 mm floor, 3 via-to-pad gaps of 0.130–0.140 mm, stock-footprint silkscreen; 0 through-hole-to-SMD | `reports/drc_dispositions.md` |
| JLCPCB DFM (JLCDFM) and BOM match | Danger: 9 mask webs at 0.10 mm (JLCPCB minimum 0.10 mm in green), 4 plated slots at 0.60 mm (minimum 0.35 mm), stock silkscreen near pads and vias. 74/74 parts matched; placement preview correct after the CPL correction | `dfm/README.md` |
| Fab BOM/CPL reconciliation | 87 BOM rows; 74 matched in CPL; 13 mechanical; 0 unmatched | `reports/bom_reconciliation.csv` |
| 3D model coverage | 87/87 resolve | `models/patch_models.py` |

The earlier 55 `lib_footprint_mismatch` warnings were an environment artifact:
the old `fp-lib-table` pointed at `/app/extensions/Library/footprints`. The
committed table now uses `${KICAD10_FOOTPRINT_DIR}`, and the same DRC reports
no footprint-library issues.

## Design figures

Calculated from the source, the BOM and the datasheets. None is measured.

| Area | Item | Value | Basis |
| --- | --- | --- | --- |
| Power | Load budget on `+3V3` | At most 160 mA: `U2` 100 mA, `U4` 30 mA, `U3` 15 mA, `U5` 5 mA (each part's registry `max_current_ma`, an upper bound, not a typical draw); LEDs 6.1 mA (1.6, 1.9 and about 1.3 mA twice); `3V3_REF` 3 mA; I2C pull-ups 1.4 mA when both lines are low | Calculated |
| Power | Inputs | `J1` 5 V (JST-XH) through `F1` and `D1`; `J2` USB-C VBUS (4.75–5.25 V) through `F2` and `D2`; the two Schottky diodes OR them onto `+5V_PROT`, so neither source back-feeds the other | Source |
| Power | Fuses | `F1`, `F2` Littelfuse 1812L050/60MR: 0.5 A hold, 1 A trip, 60 V. The 160 mA budget is 32 % of the hold current | `fab/bom.csv` ratings |
| Power | USB-C sink | `R1`, `R2` 5.1 kΩ ±1 % to GND on CC1/CC2: a 5 V default-current sink, inside Type-C's 5.1 kΩ ±20 % Rd | `fab/bom.csv`; USB Type-C specification |
| Power | Regulator dissipation | (5.25 V − 3.3 V) × 160 mA = 0.31 W, taking no diode drop. At the registry's 90 °C/W for SOT-223 that is a 28 K rise: 68 °C at 40 °C ambient | Calculated; `registry/parts/regulators/ams1117_3v3.synth.toml` |
| Power | Regulator headroom | At the 4.75 V USB minimum, less 0.45 V for `D2` (its drop at 1 A, an upper bound), `U1` sees 4.30 V: 1.0 V above the output. The AMS1117 datasheet gives 1.1 V typical dropout at 800 mA; at 160 mA it is lower, but the figure was not read from the datasheet's curve. | Calculated; AMS1117 and 1N5819HW datasheets |
| Power | Regulator stability | `C3` 47 µF tantalum (KEMET T491B476K010AT, ESR 1 Ω) plus `C4` 10 µF and `C5` 100 nF on the output; the AMS1117 datasheet asks for at least 22 µF tantalum | `fab/bom.csv`; AMS1117 datasheet |
| Power | Track width | `PWR` class 0.5 mm, `V33` and `GNDC` 0.4 mm: far above what 160 mA needs | Source net classes |
| Protection | `3V3_REF` short | `D14` and `R23` (100 Ω, 125 mW) limit a short to about 30 mA: 90 mW in `R23`, 72 % of its rating | Calculated; `fab/bom.csv` |
| Protection | ESD and transients | `D3` (PTVS6V0S1UR) on VBUS, `D4` on `+5V_PROT`, PRTR5V0U2X arrays on USB D+/D−, CC, SWD, J3 and every J5 GPIO | Source |
| Signal | I2C bus | One 4.7 kΩ pull-up pair. It allows up to 251 pF at 100 kHz and 75 pF at 400 kHz. Addresses 0x50 (`U5`) and 0x76 (`U3`) do not collide | NXP UM10204 rise times; calculated |
| Signal | USB | Full speed (12 Mbit/s) from the CH340C; the pair is routed on the `USBD` class at 0.3 mm with no impedance target, which full speed at this length does not need | Source; CH340C datasheet |
| Boot | BOOT0 | Idle RTS high keeps `Q1` on and BOOT0 low, so the MCU boots from flash whether or not a host opens the port; DTR pulls NRST through 1 kΩ | Source notes |

## Review against the rubric

Every row of [`qualification/RUBRIC.md`](../../RUBRIC.md), marked by the
author with the artifact that shows it. An independent reviewer confirms or
changes these marks.

| # | Row | Mark | Evidence |
| --- | --- | --- | --- |
| 1 | Source and netlist | **proved** | `synth validate` is clean; KiCad ERC has 0 errors; the schematic-parity DRC has 0 errors, and its 13 warnings are pins the footprints do not carry (`reports/drc_dispositions.md`); 87 components, 87 BOM rows, 0 unmatched (`reports/bom_reconciliation.csv`); no duplicate designator |
| 2 | Schematic | **limited** | `images/schematic.pdf` is plotted from `kicad/i2c_sensor_node.kicad_sch`; ERC's 2 warnings are dispositioned (`reports/erc_dispositions.md`); `i2c_sensor_node.schematic.layout.toml` keeps the SWD and strap nets on labels. `export/evidence.json` still lists 12 readability warnings, and no person has read the sheets for overlapping text |
| 3 | Placement | **limited** | Connectors flush on their hinted edges: `J1` and `J2` 0.255 mm from the left edge, `J3` 0.455 mm from the right, `J5` 0.005 mm from the top, `J4` 0.005 mm from the bottom. Courtyard fill is 33.5 % of the 44.59 × 90.10 mm board, all on the top. Decoupling is not tight: see [Limits](#limits-that-remain) |
| 4 | Routing and SI | **limited** | 0 vias in pads; no pair, skew or length budget is declared, because the only fast interface is full-speed USB. `export/evidence.json` lists 16 return-path advisories on power-entry tracks, and neither inner layer is a reference plane ([Why four layers](#why-four-layers)) |
| 5 | Fabrication | **proved** | KiCad DRC is clean on the committed board; `fab/gerbers.zip`, `fab/cpl.csv`, `fab/bom.csv` and `models/i2c_sensor_node.step` are generated from it. JLCPCB read the Gerbers as the same 4-layer board; every JLCDFM danger finding is inside JLCPCB's published capabilities, provided the board is ordered in green (or another colour with a 0.10 mm mask-bridge minimum); the CPL places every part on its pads in JLCPCB's preview (`dfm/README.md`). Synth's DFM findings are dispositioned in `reports/drc_dispositions.md` |
| 6 | Thermal and power | **limited** | Calculated in [Design figures](#design-figures): load budget, regulator dissipation, headroom, stability and fuse margin. Nothing is measured, and the headroom at minimum VBUS is not shown to be enough |
| 7 | Mechanical | **limited** | Outline 44.59 × 90.10 mm, four M2.5 holes, every connector on an edge, 87/87 parts with a 3D model, renders in `images/` and the board STEP in `models/`. No enclosure is defined and no board has been fitted |
| 8 | Evidence | **proved** | `SHA256SUMS`, `fab/SHA256SUMS`, `fab/GERBER_CONTENT_SHA256`; commands and versions in `PROVENANCE.md`; the prompt and MCP export trace in `agent-run/`; marked by rodneyosodo on 2026-12-08; what was not proved is listed below |

## Limits that remain

| Item | Fact |
| --- | --- |
| Decoupling distance | Pad to supply pad on the committed board: `C10` 3.5 mm and `C11` 4.5 mm from `U3`; `C9` 5.4 mm from `U4`; `C12` 6.6 mm from `U5`; `C7` 6.5 mm and `C6` (100 nF) 10.3 mm from `U2` pin 4; `C5` 3.3 mm, `C4` 4.7 mm and `C3` 6.6 mm from `U1`'s output, `C1` 7.2 mm and `C2` 10.8 mm from its input. The source asks for these with `near ... priority: hard` but gives no distance, so Synth has no number to hold them to. |
| Regulator headroom | 1.0 V at the 4.75 V USB minimum, against a dropout the datasheet gives as 1.1 V typical at 800 mA. Whether `+3V3` stays in regulation at minimum VBUS and full load is not shown. From `J1` at 5.0 V the headroom is 1.25 V. |
| Return paths | Both inner layers carry signals, so the 16 return-path advisories in `export/evidence.json` stand. Nothing on the board is fast enough to need a reference plane. |
| Router overrun | The router ran one `+3V3` segment 1.1 mm past the via it joins. `agent-run/tools/trim_dangling.py` cut it back to the via centre, one line of the board, and DRC was re-run (`PROVENANCE.md`). |
| 3D models | Four models in `models/` are the nearest stock geometry, not vendor models for the exact part. |

## Not verified

| Area | What is not verified |
| --- | --- |
| Hardware | No board has been fabricated, assembled, powered or run with firmware. [`reports/bring_up.md`](reports/bring_up.md) lists the bring-up checks and their pass conditions for whoever builds it: power paths, SWD, USB enumeration, the serial console and BOOT0 hold-low, the J3 UART, the I2C scan, EEPROM write and readback, and the BME680. |
| Mechanical fit | No enclosure is defined. Plug and housing fit at each edge connector is not checked. |
| Thermal | The regulator temperature is calculated from a registry thermal resistance, not measured. |
| Load | The 160 mA budget is an upper bound from registry maximums; no current is measured. |
| Component lifecycle | Every part has an MPN, and JLCPCB matched all 74 placed parts (`dfm/jlcdfm_bom_match.csv`). Stock and lifecycle status were not checked beyond the listing. |
| Independent sign-off | The rubric marks above are the author's. An independent reviewer has not confirmed them. |

## Fabrication

`fab/` contains `gerbers.zip` (Gerber + Excellon drill + drill map), `cpl.csv`
(74 placements, the four through-hole connectors included), `bom.csv` (one orderable line per reference) and their
SHA-256 sums. Every assembled part has an MPN; 63 of the 74 also carry an
LCSC number, and JLCPCB matched the other 11 (`D3`–`D13`) by MPN. The USB-C
CC resistors `R1` and `R2` are UNI-ROYAL 0603WAF5101T5E (LCSC C23186,
5.1 kΩ ±1 %), inside the ±20 % Rd tolerance USB Type-C requires.

`fab/cpl.csv` is corrected for JLCPCB: `agent-run/tools/jlc_cpl.py` adds the
rotation JLCPCB's library needs for the SOIC, TSSOP, SOT-223, SOT-23, SOT-143,
LGA-8 and tantalum packages and places the connectors at the centre of their
pads. Without it JLCPCB's preview put four ICs, `C3` and the connectors off
their pads. The drill files are split into `-PTH.drl` and `-NPTH.drl`, as
JLCPCB recommends. Order the board with a **green** (or red, yellow, blue or
purple) solder mask: the `J2` mask webs are 0.10 mm, JLCPCB's minimum for
those colours; black and white need 0.13 mm. See [`dfm/README.md`](dfm/README.md).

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
