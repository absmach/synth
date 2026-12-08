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

The router ends one +3V3 segment on B.Cu 1.1 mm past the via at
(32.8, 35.8) mm that it joins. The segment overlaps the via, so the net is
connected, but KiCad reports the overrun as `track_dangling`.
`agent-run/tools/trim_dangling.py` moves exactly the segments a DRC report
names as `track_dangling` back to the centre of the same-net via they
overlap (here 9.300 mm to 8.202 mm; one line of the board changes), and
DRC is then re-run. The result above is after that step.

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
`--dfm-gate`). Measured on the committed `kicad/i2c_sensor_node.kicad_pcb`
with Synth's DFM rules against the 4-layer `jlcpcb` profile
(`synth_drc::dfm::check_dfm`, 2026-12-07):

| Rule | Count | Disposition |
| --- | --- | --- |
| `solder_mask_opening` (Danger) | 15 | All on `J2` (USB-C, HRO TYPE-C-31-M-12 land): every sliver measures **0.100 mm**, at JLC's 0.1 mm minimum, not under it. These are reported through nanometre rounding; the fix is in absmach/synth#376 (`fix(drc): stop reporting mask slivers that sit exactly at the floor`). The webs are buildable as drawn. |
| `tht_to_smd` (Danger) | 0 | Fixed: see below. |
| `pad_to_pad` (Warning) | 3 | Vias 0.140 mm and 0.130 mm from `J2` A5 and 0.140 mm from `J2` A7, against 0.150 mm. Above the 0.127 mm copper clearance KiCad DRC enforces; above JLCPCB's 0.10 mm minimum; JLCDFM reports the closest as a warning (`dfm/README.md`). |
| `silk_to_hole` / `silk_to_pad` (Danger) | 36 / 9 | Stock footprint silkscreen. KiCad and JLC clip silkscreen from exposed copper and holes at Gerber generation; JLCDFM reports the same as cosmetic silkscreen findings (`dfm/README.md`). |
| `silk_line_width` (Warning) | 242 | Stock footprint artwork at 0.12 mm, under JLC's 0.15 mm recommendation; legible at JLC's process. |

**F1/F2 footprint mismatch, fixed.** `F1` and `F2` are sourced as Littelfuse
1812L050/60MR (LCSC C87383), an SMD 1812 PPTC, but the package's `polyfuse`
part placed `Fuse:Fuse_Bourns_MF-RG300`, a through-hole radial footprint, so
the BOM and CPL asked the assembler to place an SMD part on through-hole pads.
The two `tht_to_smd` findings (2.011 mm and 1.922 mm against 2.1 mm) were
those radial pads. `user-registry/polyfuse.synth.toml` now places
`Fuse:Fuse_1812_4532Metric`: KiCad's 1812 land, 3.15 mm between 3.4 x
1.125 mm pads, against Littelfuse's recommended 3.15 mm gap with
3.45 x 1.78 mm pads (the same gap, narrower pads). The rating is the
datasheet's 60 V, 0.5 A hold. The board was re-placed and re-routed with it;
the CPL places both fuses as `Fuse_1812_4532Metric` SMT parts, and the
`tht_to_smd` rule reports nothing.

JLCPCB's own DFM check (JLCDFM) of `fab/gerbers.zip` and its BOM and CPL
match are recorded in [`../dfm/README.md`](../dfm/README.md).
