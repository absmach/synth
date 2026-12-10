# E-SYNTH-KICAD-102 — the output directory is not empty

**Severity:** error
**Stage:** import — board

## What this means

The import writes a complete project: the `.synth` source, its placement
sidecar and the import report. It refuses to write into a directory that
already holds anything, because the files it would replace may be the only
copy of a design someone edited.

Nothing is overwritten: the check runs before the first write, and the
existing directory is left exactly as it was.

## Minimal reproduction

```console
$ ls project/
board.synth
$ synth import kicad design.kicad_pcb --out project/
error: E-SYNTH-KICAD-102: output directory `project` is not empty; choose an empty directory or remove it first
```

## Suggested fix

- Import into a new directory: `--out project-import/`.
- Or move the existing project out of the way first. The import never merges
  into an existing source tree; merging would have to guess which parts and
  nets are duplicates.
