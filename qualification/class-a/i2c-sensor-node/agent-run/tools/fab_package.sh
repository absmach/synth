#!/usr/bin/env bash
# fab_package.sh <package-root> : build fab/ from kicad/ and export/
set -euo pipefail
root=$(cd "${1:-$(dirname "$0")/../..}" && pwd)
name=i2c_sensor_node
pcb="$root/kicad/$name.kicad_pcb"
out="$root/fab"
rm -rf "$out"; mkdir -p "$out/gerbers"
kicad-cli pcb export gerbers \
  --layers F.Cu,In1.Cu,In2.Cu,B.Cu,F.Paste,B.Paste,F.SilkS,B.SilkS,F.Mask,B.Mask,Edge.Cuts \
  --subtract-soldermask --check-zones -o "$out/gerbers/" "$pcb" >/dev/null
kicad-cli pcb export drill --format excellon --drill-origin absolute \
  --excellon-units mm --generate-map --map-format pdf -o "$out/gerbers/" "$pcb" >/dev/null
python3 - "$out/gerbers" "$out/gerbers.zip" <<'PY'
import os, sys, zipfile
src, dst = sys.argv[1:3]
with zipfile.ZipFile(dst, "w", zipfile.ZIP_DEFLATED) as z:
    for n in sorted(os.listdir(src)):
        z.write(os.path.join(src, n), n)
print(len(os.listdir(src)), "files zipped")
PY
kicad-cli pcb export pos --format csv --units mm --side both --exclude-dnp \
  -o "$out/pos_raw.csv" "$pcb" >/dev/null
python3 - "$out/pos_raw.csv" "$out/cpl.csv" <<'PY'
import csv, sys
rows = list(csv.DictReader(open(sys.argv[1])))
with open(sys.argv[2], "w", newline="") as f:
    w = csv.writer(f)
    w.writerow(["Designator", "Val", "Package", "Mid X", "Mid Y", "Rotation", "Layer"])
    for r in rows:
        w.writerow([r["Ref"], r["Val"], r["Package"], f'{float(r["PosX"]):.6f}',
                    f'{float(r["PosY"]):.6f}', f'{float(r["Rot"]):.6f}',
                    "Top" if r["Side"].lower() == "top" else "Bottom"])
print(len(rows), "placements")
PY
rm -f "$out/pos_raw.csv"
python3 "$(dirname "$0")/bom_orderable.py" "$root/export/bom.csv" \
  "$(dirname "$0")/sourcing.csv" "$out/bom.csv"
( cd "$out" && sha256sum gerbers.zip cpl.csv bom.csv > SHA256SUMS )
cat "$out/gerbers.zip" | sha256sum | cut -d' ' -f1 > "$out/GERBER_CONTENT_SHA256"
ls -la "$out"
