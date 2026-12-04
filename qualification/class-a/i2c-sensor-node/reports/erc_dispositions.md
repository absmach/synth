# KiCad ERC dispositions

Schematic: `kicad/i2c_sensor_node.kicad_sch` (the exported schematic with the
CH340C V3 pin type patched by `agent-run/tools/patch_v3_pin.py`).
Command:

```sh
KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols \
kicad-cli sch erc --format json --severity-all \
  -o reports/kicad_erc.json kicad/i2c_sensor_node.kicad_sch
```

Result: **0 errors, 2 warnings.**

| Warning | Disposition |
| --- | --- |
| `Symbol 'IRLML6244' doesn't match copy in library 'Transistor_FET'` (Q1) | The design uses the registry-authored IRLML6244 symbol; its graphical body/field details differ from the stock KiCad library copy. The pad map, pin numbers and netlist are unchanged. |
| `Pins of type Bidirectional and Power output are connected` (U3 pin 5 SDO to a GND PWR_FLAG) | BME680 SDO is tied to GND to select I2C address 0x76. In I2C mode SDO is a static input, so the PWR_FLAG on GND is not driven by the sensor. This is the documented address strap, not a driver conflict. |

## CH340C V3

At VCC = 3.3 V the CH340C V3 pin is tied to the supply, not a second supply
output; at VCC = 5 V it is the internal regulator tap. The shipped KiCad
symbol types it `power_out`, which makes ERC compare it with the AMS1117
output. The package user registry models the pin as `passive` for Synth, and
`patch_v3_pin.py` applies the same type to the committed KiCad symbol. The
circuit is unchanged: V3 is connected to +3V3, as the datasheet requires for
3.3 V operation.

The earlier `multiple_net_names` warnings for `SWCLK_MCU`/`SWDIO_MCU` and
`CH340_STRAP`/`RTS_N` are gone: `i2c_sensor_node.schematic.layout.toml`
forces those nets to label stubs, so the exporter no longer draws a shared
wire between two nets.
