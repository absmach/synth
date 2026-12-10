# W-SYNTH-KICAD-106 — a board's own footprint could not be written

**Severity:** warning
**Stage:** import — parts

## What this means

A footprint the registry does not know became a generated, unverified Tier-2
part. A board made outside Synth embeds a full copy of every footprint it
uses, and the import writes that copy as a real `.kicad_mod` beside the part
in the user registry, so the export resolves it like any other footprint.

This warning says the copy could not be written: the board carries no embedded
footprint definition the import can turn into a library footprint, or the user
registry refused the file. The import still succeeds, so the rest of the board
is not blocked. The generated part names the reduced library id, which resolves
to nothing until the file exists, so a later export refuses the board with
`E-SYNTH-EXPORT-001` rather than guessing the pads.

An id that cannot be a file name is not a failure: the copy is written under a
reduced id (`../../etc/passwd` becomes `etc_passwd`) and the part names that.

## Minimal reproduction

```json
{ "what": "footprint", "name": "MyLib:CustomConnector",
  "detail": "the board's copy of the footprint could not be written to `/home/me/.local/share/synth/registry/parts/footprints/MyLib.pretty/CustomConnector.kicad_mod`: Permission denied (os error 13); export will refuse the generated part until the .kicad_mod is supplied" }
```

## Suggested fix

- Make the user registry writable (`SYNTH_USER_REGISTRY_DIR`, or the default
  `~/.local/share/synth/registry/parts`), then import again, or
- Copy the `.kicad_mod` into the Tier-2 footprint directory and set
  `SYNTH_USER_FOOTPRINT_DIR` to its parent, or
- Point the generated part at a KiCad stock footprint with the same pads, or
- Author the part in the registry with a footprint the exporter can resolve.
