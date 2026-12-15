# E-SYNTH-DRC-032 — module antenna does not reach the board edge

**Severity:** error (blocking)
**Stage:** drc — RF placement

## What this means

A module with a printed or chip antenna (an ESP32-WROOM, an ESP32-C3/C6
MINI) must have its antenna end at the board edge, or hanging past it. With
the antenna over the board, the ground plane and nearby copper sit in its
near field: the antenna detunes and the range drops. Module makers' layout
guides ask for the antenna at the edge for this reason.

## How the check works

A part declares where its antenna is under `[footprint_dimensions]`:

```toml
antenna_face = "top"
antenna_plane_offset_mm = 15.74
```

`antenna_face` is the side of the footprint, in its unrotated KiCad frame,
where the antenna end is. `antenna_plane_offset_mm` is the distance from the
footprint origin to the end of the module body on that side, read from the
footprint's `F.Fab` outline. It is not the courtyard: a module's courtyard
includes its antenna keep-out, which reaches far past the body (21 mm for the
ESP32-WROOM-32). The two go together; the registry refuses one alone.

The rule turns the face with the part, mirrored for a part on the bottom
side, takes the board edge it points at, and fails when the antenna end sits
more than 0.5 mm inside that edge. Hanging past the edge passes.

On a finished board (`synth drc --board`), an antenna module turned by an
angle that is not a quarter turn is reported under this code too.

| Part | Footprint | Face | Offset |
|------|-----------|------|--------|
| ESP32-WROOM-32 | `RF_Module:ESP32-WROOM-32` | top | 15.74 mm |
| ESP32-C3-MINI | `RF_Module:ESP32-C6-MINI-1` | top | 11.0 mm |

## Minimal reproduction

```synth
board "b" {
  layers 2
  outline 60mm x 50mm
  component U1: mcu "esp32_wroom_32"
}
```

Place U1 with its antenna end 10 mm below the top edge. The rule reports how
far inside the edge the antenna end sits.

## Suggested fix

Move the module to the edge its antenna faces, or turn it so the antenna
faces the nearest edge, until the antenna end is flush with the edge or past
it. Keep the footprint's keep-out clear of copper.
