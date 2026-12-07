# E-SYNTH-KICAD-101 — the input is not a readable KiCad board

**Severity:** error
**Stage:** import — board

## What this means

`synth import kicad` and the MCP tool `synth_import_project` read the
`.kicad_pcb` through the same s-expression reader DRC uses. The file did not
start with `kicad_pcb`, or it was not a balanced s-expression. The import
stops before writing anything.

An unreadable file is never treated as an empty board. An empty board passes
every "is anything missing?" check, so a malformed input accepted as empty
would export a blank project and look successful.

The same code is reported when a file the import did write could not be
written (a permission error, a full disk).

## Minimal reproduction

```console
$ synth import kicad design.kicad_pcb --out project/
error: E-SYNTH-KICAD-101: `design.kicad_pcb` is not a readable KiCad board: expected a `kicad_pcb` document, found `kicad_sch`
```

## Suggested fix

- Pass the board file, not the schematic: `board.kicad_pcb`.
- If the file was written by another tool, open it in KiCad once and re-save
  it; the reader accepts KiCad's own output.
- For a write failure, check that `--out` is writable and has free space.
