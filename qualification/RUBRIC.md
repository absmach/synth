# Qualification review rubric

Use this when a human reviews a board package. Every row must be marked
**proved**, **limited** or **unsupported**, with the artifact that shows it.

Review the board's own directory under `qualification/class-*/*/`. The
`README.md` there is the qualification write-up and `PROMPT.md` is the brief
it answers; there is no separate qualification document. The package is
`fab/` (`bom.csv`, `cpl.csv`, `gerbers.zip`), `images/` (`top.png`,
`bottom.png`, `angled.png`, `schematic.pdf`), `kicad/` (the exported project)
and `models/` (the STEP files), with a `SHA256SUMS` over all of it.

Run `python3 scripts/check_qualification_packages.py` before the review. It
proves the package is complete and that every hash matches the file on disk,
for every positive row of `qualification/matrix.toml`. It skips the negative
row (`expect = "fail"`), which is a compiler test rather than a package and is
not reviewed here. The automated half of the review is in
`docs/qualification-matrix.md`.

1. **Source and netlist** — symbols resolve, pin maps match the datasheets,
   required pins are connected, no duplicate refdes, and `fab/bom.csv` agrees
   with the netlist and the placed footprints.
2. **Schematic** — `images/schematic.pdf` is readable at a sensible zoom: no
   overlapping text, labels on one wire, every net named or intentionally
   auto-named, and nothing past the page edge.
3. **Placement** — connectors flush on their hinted edges, decoupling within
   its declared distance, courtyard fill reported, and no part under a
   keepout; check this against `kicad/*.kicad_pcb`, not the render.
4. **Routing and SI** — declared pair gap and skew, length budgets, return
   vias for fast edges, plane continuity, and no via in a pad unless the
   process allows it (and `fab/cpl.csv` agrees).
5. **Fabrication** — `fab/gerbers.zip`, `fab/cpl.csv`, `fab/bom.csv` and
   `models/*.step` open in KiCad, DRC is clean, DFM danger rows are reviewed,
   and mask and silkscreen limits are met.
6. **Thermal and power** — dissipation estimated from the board load,
   derating, the thermal via and copper path, and regulator stability and
   sequencing.
7. **Mechanical** — board outline, mounting holes, connector access, assembly
   clearance, and the 3D views in `images/top.png`, `images/bottom.png` and
   `images/angled.png`.
8. **Evidence** — the hashes in `SHA256SUMS`, the commands, the router and
   KiCad versions, the reviewer's name and date in the board `README.md`, and
   an explicit list of what Synth did not prove.

A package with an unmarked row is not qualified. Record each verdict in the
board's `README.md`; do not add a second qualification document.

A `SHA256SUMS` mismatch, a missing package file or an unlisted board is a
defect in the package, not a review finding: fix the package first.
