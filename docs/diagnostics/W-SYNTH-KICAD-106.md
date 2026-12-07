# W-SYNTH-KICAD-106 — a generated part names a footprint KiCad does not carry

**Severity:** warning
**Stage:** import — parts

## What this means

A footprint the registry does not know became a generated, unverified Tier-2
part. The part records the footprint's library id, and the exporter needs that
footprint's real `.kicad_mod` geometry. This warning says the bundled KiCad
footprint library does not carry it: it is a project-local or supplier
footprint.

The import still succeeds, so the rest of the board is not blocked. A later
export refuses the board with `E-SYNTH-EXPORT-001` until the footprint is
supplied, because the exporter would otherwise guess the pads.

## Minimal reproduction

```json
{ "what": "footprint", "name": "MyLib:CustomConnector",
  "detail": "the generated part names a footprint the bundled KiCad library does not carry; export will refuse it until the .kicad_mod is supplied" }
```

## Suggested fix

- Copy the `.kicad_mod` into the Tier-2 footprint directory and set
  `SYNTH_USER_FOOTPRINT_DIR` to its parent, or
- Point the generated part at a KiCad stock footprint with the same pads, or
- Author the part in the registry with a footprint the exporter can resolve.
