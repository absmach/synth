# KiCad DRC and schematic-parity dispositions

Board: `kicad/i2c_sensor_node.kicad_pcb` (the routed board from `export/`).
Command:

```sh
KICAD10_FOOTPRINT_DIR=/usr/share/kicad/footprints \
KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols \
kicad-cli pcb drc --format json --severity-all --refill-zones \
  --schematic-parity -o reports/kicad_drc.json kicad/i2c_sensor_node.kicad_pcb
```

Result: **0 violations, 0 unconnected items, 13 schematic-parity warnings.**

The footprint library table is `reports/fp-lib-table` and resolves through
`${KICAD10_FOOTPRINT_DIR}`. With that table the 55 `lib_footprint_mismatch`
warnings from the previous package do not occur; the previous table pointed at
`/app/extensions/Library/footprints`, which does not exist outside that build
container.

## Parity warnings

| Warning | Count | Disposition |
| --- | ---: | --- |
| `Pad missing net given by schematic (unconnected-(J2-SBU1-PadA8))`, `SBU2-PadB8` | 2 | `J2` SBU1/SBU2 are present on the 16-pin HRO footprint but are intentionally not connected; the schematic symbol marks them no-connect. |
| `No pad found for pin A2/A3/A10/A11/B2/B3/B10/B11 in schematic` | 8 | The `Connector:USB_C_Receptacle` symbol models the full Type-C pinout, while the HRO 16-pin footprint only carries the pads it has. The board connects the primary power/ground/data pins (A1/A4/A5/A6/A7/A9/A12/B1/B4/B5/B6/B7/B9/B12 and shield); the missing pad names are alternate pins, not open copper. |
| `Pad missing net given by schematic (unconnected-(U4-NC-Pad7/Pad8))` | 2 | CH340C pins 7 and 8 are no-connect on the symbol and have no net on the footprint. |
| `Pad missing net given by schematic (unconnected-(D9-I/O2-Pad3))` | 1 | SOT-143 protection array `D9` has one spare pin; it is intentionally unused. |

These are symbol-to-footprint representation differences, not copper
disconnects: the same DRC reports 0 unconnected items, and the router's
independent connectivity check reports 0 open nets.

## Design-rule note

The `GNDC` net class uses 0.17 mm clearance rather than 0.20 mm. The compact
J5/ground-stitch geometry needs 0.180 mm; 0.17 mm is still twice JLCPCB's
standard 0.10 mm minimum and above the router's 0.127 mm process floor.

## Advisory findings

`export/evidence.json` records 16 signal-integrity advisories (power-entry
traces without an inner reference plane) and 12 schematic-readability
warnings. They are advisory: the release verdict is `READY`, and none is a
DRC error or an unconnected item.

## DFM

The DFM checks are advisory and are not gated for this package (no
`--dfm-gate`). The known categories are library silkscreen lines at 0.12 mm
(the stock footprint artwork, not the reference labels), the USB-C 0.5 mm
solder-mask slivers inherent to the HRO land pattern, and through-hole-to-SMD
clearances on the two PTC fuses and the SWD header. They require the
independent fabrication review listed in `FOLLOWUPS.md`; this package is not
an approved order.
