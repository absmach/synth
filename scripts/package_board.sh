#!/usr/bin/env bash
# package_board.sh <board-dir> <export-out-dir> <stem>
# Assembles the single-package-shape artefacts (kicad/, fab/, images/,
# models/, SHA256SUMS) from a synth export-kicad output directory.
set -euo pipefail
board="$1"; out="$2"; stem="$3"

mkdir -p "$board/kicad" "$board/fab" "$board/images" "$board/models"

# --- kicad project (routed board + schematic) ---
for ext in kicad_pcb kicad_pro kicad_sch kicad_sym kicad_dru; do
  cp "$out/$stem.$ext" "$board/kicad/$stem.$ext"
done
cp "$out/sym-lib-table" "$board/kicad/sym-lib-table"

# --- fab: BOM + CPL straight from the export ---
cp "$out/bom.csv" "$board/fab/bom.csv"
cp "$out/pnp.csv" "$board/fab/cpl.csv"

# --- fab: gerbers + drill (KiCad .gbr extensions, split PTH/NPTH + maps) ---
rm -rf "$board/fab/_gerb"; mkdir -p "$board/fab/_gerb"
kicad-cli pcb export gerbers --no-protel-ext --output "$board/fab/_gerb/" "$board/kicad/$stem.kicad_pcb" >/dev/null
kicad-cli pcb export drill --excellon-separate-th --generate-map --output "$board/fab/_gerb/" "$board/kicad/$stem.kicad_pcb" >/dev/null
rm -f "$board/fab/gerbers.zip"
abs_board="$(cd "$board" && pwd)"
(cd "$board/fab/_gerb" && zip -q -X "$abs_board/fab/gerbers.zip" ./*)
rm -rf "$board/fab/_gerb"

# --- images: top / bottom / angled renders + schematic pdf ---
kicad-cli pcb render --side top --output "$board/images/top.png" "$board/kicad/$stem.kicad_pcb" >/dev/null
kicad-cli pcb render --side bottom --output "$board/images/bottom.png" "$board/kicad/$stem.kicad_pcb" >/dev/null
kicad-cli pcb render --side top --rotate "-45,0,45" --output "$board/images/angled.png" "$board/kicad/$stem.kicad_pcb" >/dev/null
kicad-cli sch export pdf --output "$board/images/schematic.pdf" "$board/kicad/$stem.kicad_sch" >/dev/null

# --- 3D model ---
kicad-cli pcb export step --output "$board/models/$stem.step" "$board/kicad/$stem.kicad_pcb" >/dev/null

# --- hashes ---
(cd "$board" && grep -v "^#" SHA256SUMS | awk '{print $2}' | while read -r f; do
  [ -f "$f" ] || echo "NOTE: new file not in SHA256SUMS template: $f"
done)
echo "packaged $stem"
