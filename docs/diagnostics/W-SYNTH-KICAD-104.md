# W-SYNTH-KICAD-104 — the schematic disagrees with the board

**Severity:** warning
**Stage:** import — schematic

## What this means

An optional `.kicad_sch` adds sheet groups, symbol properties and no-connects
to the imported source. The board is the authority for what exists: a
schematic that names a part the board does not have, or omits a part the board
does have, is reported instead of merged silently.

The import still succeeds. Board components missing from the schematic are
kept, grouped under `not in schematic`; symbols that are only in the
schematic are never added to the board. A symbol whose `Footprint` property
differs from the footprint on the board is reported too; the board's footprint
wins.

The same code covers a schematic that could not be read, is not a
`kicad_sch` document, nests deeper than 16 sheets, or instantiates the same
sheet file twice.

## Minimal reproduction

```console
$ synth import kicad board.kicad_pcb --sch board.kicad_sch --out project/
imported 2 parts (2 matched, 0 generated), 3 nets, 2 layers -> project/board.synth
1 item(s) were not imported exactly; see the report.
```

The report lists each disagreement by reference designator:

```json
{ "what": "schematic", "name": "R3",
  "detail": "the symbol is in the schematic but not on the board; it was not merged" }
```

## Suggested fix

- Re-export the schematic from KiCad if it is stale, or pass the schematic
  that belongs to this board.
- If the board really is ahead of the schematic, edit the imported `.synth`
  source: it is now the design's source of truth.
