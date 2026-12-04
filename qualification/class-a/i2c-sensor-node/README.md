# I2C Sensor Node (Class A)

A USB-C powered STM32G030 sensor node with BME680 environmental sensing,
24LC256 EEPROM, AMS1117-3.3 regulation, SWD debug and JST-XH power input.

**Status: engineering draft, not qualified.** The source validates and the
exported board has 0 unconnected items. KiCad DRC reports 57 warnings (55
lib_footprint_mismatch, 2 track_dangling) and 0 errors; these warnings are not
dispositioned. The board is **not fabricated, assembled or qualified**. Do not
treat this revision as a qualification pass.

Prompt to reproduce: [`PROMPT.md`](PROMPT.md).

## The board

| Group | Parts / function |
| --- | --- |
| MCU | STM32G030F6P6 (TSSOP-20), decoupling, reset/SWD |
| Sensors/storage | BME680 on I2C, 24LC256 EEPROM on I2C, pull-ups |
| Power | USB-C input, AMS1117-3.3 LDO, JST-XH power input, bulk/decoupling caps |
| Debug/service | SWD debug header, USB-C programming/power |

## Layout

| Item | Value |
| --- | --- |
| Routing | Routed board committed in `kicad/`; 0 unconnected items in exported DRC |
| Fab package | `fab/gerbers.zip`, `fab/bom.csv`, `fab/cpl.csv` (canonical copies of generated files) |
| 3D | `models/i2c_sensor_node.step`; `models/patch_models.py` makes model paths portable |
| Images | `images/top.png`, `images/bottom.png`, `images/angled.png`, `images/schematic.pdf` |

## Checks

| Check | Result | Notes |
| --- | --- | --- |
| `synth validate` | recorded in package | re-run before release |
| KiCad PCB DRC | 0 unconnected, 57 warnings, 0 errors | 55 `lib_footprint_mismatch`, 2 `track_dangling`; warnings not dispositioned |
| ERC | not dispositioned | qualification gate remains open |
| Fabrication | package generated, not approved | no independent DFM/fab review |

## Not verified by Synth

- DRC warning disposition and footprint-library mismatch review.
- Fabrication, assembly, bring-up, and sensor/I2C functional test.
- Power integrity, USB behavior, and enclosure/mechanical fit.
- Independent component sourcing/lifecycle review.

`qualification.json` keeps `qualified: false`.
