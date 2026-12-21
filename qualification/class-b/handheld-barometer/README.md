# Handheld barometer (Class B)

A 4-layer, USB-C rechargeable handheld barometer and altimeter. An ESP32-C3
module reads a BMP280 pressure sensor and drives an I2C OLED module on a pin
header. A BQ24074 charges one LiPo cell from USB-C and an AP7361C makes the
3.3 V rail.

**Status: engineering draft, not qualified.** The board routes and passes
Synth's release gate with the router and compiler below. It has not been
fabricated or powered, and no human has reviewed it. Do not order this
revision as a qualified design.

Prompt to reproduce: [`PROMPT.md`](PROMPT.md).

## The board

| Item | Value |
|---|---|
| Source | `handheld_barometer.synth` |
| Outline | 64.99 x 73.86 mm, 4 copper layers |
| Parts | 40 BOM rows |
| MCU | ESP32-C3-MINI-1 (`esp32_c3_mini`) |
| Sensor | BMP280 (`bmp280_pressure`), I2C |
| Display | 4-pin header J3 for an OLED module: GND, VCC, SCL, SDA |
| Charger | BQ24074 (`bq24074`) |
| Regulator | AP7361C-3.3 (`ap7361c_33e`), 1 A |
| Battery | JST PH 2-pin J2 |
| Input | USB-C J1 with 5.1k CC pull-downs and ESD on D+/D- |

Charger settings follow the TI BQ24074 datasheet:

- EN1 high and EN2 low select the 500 mA USB input limit.
- ISET 3.0k sets about 300 mA of charge current.
- ILIM 3.3k, TMR 50k, TS 10k to ground (no thermistor). ITERM is left open.
- CHG is open drain and lights LED D3 through 1k from the system rail.

## Checks

Measured on the committed board.

| Check | Result |
|---|---|
| Router | FastRoute 0.1.14 |
| Routing | 23 nets connected, 0 open, 372 segments, 57 vias |
| KiCad 10.0.8 DRC (board rules, zones refilled) | 0 errors, 0 unconnected |
| DRC warnings | 3 silkscreen over copper, 2 silkscreen edge clearance |
| `synth export-kicad --gerbers --drill --step --pnp` | exit 0 |
| Release gate | `production`, `release_ready: true` |

The release gate covers Synth's routing and export gates only. It is not a
fabrication approval or a component review.

Advisories the compiler left open:

- `W-SYNTH-PLACE-008`: C5 is 10.7 mm from `U2.vdd` (limit 8.0 mm) and D1 is
  10.3 mm from `J1.dp` (limit 10.0 mm).
- `W-SYNTH-DRC-013`: two parallel runs, 15.9 mm on B.Cu at 0.210 mm and
  3.5 mm on F.Cu at 0.140 mm.
- `W-SYNTH-DRC-016`: two layer changes with no ground return via within
  0.80 mm.
- `E-SYNTH-ESD-001`: no reverse-polarity protection on VBUS and no ESD on CC1
  and CC2.
- `E-SYNTH-CONNECT-009`: the open-drain CHG net has no pull-up. The LED and
  its 1k resistor to the system rail are the pull-up.

## Antenna

The ESP32 module keeps the stock footprint keepout, about 43 x 20 mm. The
antenna end of the module does not reach the board edge, which the registry
asks for. Pinning U2 to the top edge with `placement_hint { edge: top }` was
tried and the gate blocked the export (one isolated ground pour island).
RF performance is not verified.

## Fabrication package

- `fab/gerbers.zip`: 4 copper layers, mask, paste, silkscreen, edge and
  drill.
- `fab/bom.csv` and `fab/cpl.csv` come from the export.
- `models/handheld_barometer.step`.
- `images/`: top, bottom, angled and the schematic.

## Parts

15 of 40 BOM rows have no MPN: C1 to C11, J2, R12, R14 and U5 (the BQ24074).
`esp32_c3_mini` uses a synthetic symbol and the ESP32-C6-MINI-1 footprint.
Nothing in this package is a sourced, reviewed part list.

## Not verified

- No fabrication, power-on, charge test or RF measurement.
- No human review. The reviewer name and date are blank on purpose.
- Charger resistor values come from the datasheet formulas and were not
  measured.
- No thermal estimate for U1 or U5 (`W-SYNTH-THERMAL-002`).
- The 3.3 V rail load (ESP32-C3 peak 350 mA plus the sensor) is checked by
  the compiler only.
- The route is FastRoute only. The CI matrix pins KiCadRoutingTools, so this
  row is not run there.
- The OLED pin order is the common module order and must be checked against
  the module you buy.

## Commands

Compiler: `synth 0.1.8` built from `absmach/synth` main `5234fabd`. KiCad
10.0.8, FastRoute 0.1.14.

```sh
synth export-kicad qualification/class-b/handheld-barometer/handheld_barometer.synth \
  --registry registry/parts --out <dir> --router fastroute \
  --fastroute-binary <fastroute> --gerbers --drill --step --pnp --force
scripts/package_board.sh qualification/class-b/handheld-barometer <dir> handheld_barometer
```
