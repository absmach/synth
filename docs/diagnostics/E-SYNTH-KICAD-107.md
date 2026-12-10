# E-SYNTH-KICAD-107 — the copper sidecar cannot be used

**Severity:** error
**Stage:** import/export — copper

## What this means

The copper an imported project carries lives in `<board>.copper.toml` beside
the source. The file is versioned, and this Synth reads version `1`. A file
that declares another version was written by a newer or older Synth whose
fields may not mean what this version means, so it is refused rather than
merged as though they did. The same code covers a sidecar that cannot be read
at all (missing, unreadable, malformed TOML) and an exported board that cannot
be read back before the copper is merged into it.

The export stops before it claims the board is complete; nothing is silently
exported without the copper the sidecar describes. This is why a sidecar from
a newer Synth is a hard error and not a warning: exporting the board without
its tracks, arcs, vias and zones would look like a successful export of an
un-routed board.

## Minimal reproduction

```console
$ synth import kicad old-board.kicad_pcb --out project/
$ sed -i 's/^version = 1$/version = 99/' project/old-board.copper.toml
$ synth export-kicad project/old-board.synth --out out/
error: E-SYNTH-KICAD-107: copper sidecar `project/old-board.copper.toml`
declares version 99; this Synth reads version 1
```

Through MCP the same refusal comes back from `synth_export` as a tool error
carrying the code.

## Suggested fix

- Update Synth so the sidecar version it writes is the one you have, or check
  out the revision that produced the project and export with it.
- If the file was edited by hand, restore `version = 1` and keep each item's
  `sexp` as a KiCad `(segment …)`, `(arc …)`, `(via …)` or `(zone …)` block.
- If the sidecar is corrupt, re-run the import of the original `.kicad_pcb`
  into an empty directory; import never merges into an existing project.
