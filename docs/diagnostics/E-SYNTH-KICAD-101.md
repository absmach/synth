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
would export a blank project and look successful. For the same reason a board
that parses but declares no footprints, or no copper layers, is refused: a
truncated file and an unsupported format both look like an empty board.

This reader understands the KiCad 6+ `(footprint …)` board format. A KiCad 5
board keeps its parts in `(module …)`, which it does not parse, so a KiCad 5
board is refused with this code rather than imported empty: open it in KiCad
and save it in the current format first.

The same code is reported when a file the import did write could not be
written (a permission error, a full disk). The files written before that
failure stay on disk; removing the output directory is enough to retry.

## Minimal reproduction

```console
$ synth import kicad design.kicad_pcb --out project/
error: E-SYNTH-KICAD-101: `design.kicad_pcb` is not a readable KiCad board: expected a `kicad_pcb` document, found `kicad_sch`
$ synth import kicad empty.kicad_pcb --out project/
error: E-SYNTH-KICAD-101: `empty.kicad_pcb` is not a readable KiCad board: the board declares no footprints; it is empty or truncated, not a project to import
```

## Suggested fix

- Pass the board file, not the schematic: `board.kicad_pcb`.
- If the file was written by another tool, open it in KiCad once and re-save
  it; the reader accepts KiCad's own output.
- For a KiCad 5 board, open it in KiCad 6 or later and save it, then import
  the saved file.
- For a write failure, check that `--out` is writable and has free space.
