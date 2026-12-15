# E-SYNTH-SIDECAR-001 — a layout sidecar asks for an unsupported rotation

**Severity:** error
**Stage:** load (schematic layout / PCB placement)

## What this means

The layout model only has quarter turns: a placement's rotation is one of
`0`, `90`, `180` or `270` degrees. A hand-authored layout sidecar
(`<design>.schematic.layout.toml` or `<design>.placement.layout.toml`) that
sets any other value cannot be represented, so Synth refuses the file instead
of silently placing the part at 0°.

## Minimal reproduction

Set `rotation = 45` on a component in `board.placement.layout.toml` (or the
schematic sidecar) and run `synth export-kicad board.synth --out out/`:

```console
error: E-SYNTH-SIDECAR-001: sidecar `board.placement.layout.toml` sets rotation 45 for `R1`; supported rotations are 0, 90, 180, 270 degrees
```

## Suggested fix

Change the component's `rotation` in the sidecar to `0`, `90`, `180` or
`270`. For a rotation the board actually needs at another angle, rotate the
footprint in the design source or use the nearest quarter turn; the KiCad
importer snaps non-quarter-turn footprint angles and reports
`W-SYNTH-KICAD-105`.
