#!/usr/bin/env bash
# repackage_all.sh — package every successful rebuild in /tmp/opencode/rebuild:
#   package_board.sh -> 3D model mapping -> JLC CPL / curated BOM / din-io patch /
#   rtd scratch renders -> SHA256SUMS. Run from the repo root after rebuild_all.sh.
# Boards whose export failed are skipped (committed package stands).
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/opencode/rebuild
KPY=/usr/bin/python3

pkg_ok() { grep -q "^routed" "$OUT/$1.log" 2>/dev/null; }

# ---------- generic: package + map 3D models from reference ----------
generic() { # stem, dir
  local stem=$1 dir=$2
  pkg_ok "$stem" || { echo "SKIP $stem (export failed)"; return 0; }
  scripts/package_board.sh "qualification/$dir" "$OUT/$stem" "$stem" 2>&1 | grep -v "image handler" | tail -n 1
  if [ -f "$OUT/$stem/ref_$stem.kicad_pcb" ]; then
    $KPY scripts/map_models.py "$OUT/$stem/ref_$stem.kicad_pcb" \
      "qualification/$dir/kicad/$stem.kicad_pcb" 2>&1 | grep -v "image handler" | tail -n 1
  fi
}

# ---------- buck / estop / hdmi: generic (buck F1 was mapped in committed pcb) ----------
generic buck class-b/buck
generic estop_baseline class-d/estop-negative
generic ice40_hdmi_node class-c/ice40-hdmi-node
generic ice40_bga_node class-c/ice40-bga-node
generic ice40_sdram_node class-c/ice40-sdram-node
generic multirail_compute_node class-c/multirail-compute-node
generic irrigation_controller class-a/irrigation-controller

# ---------- i2c: generic + JLC CPL ----------
generic i2c_sensor_node class-a/i2c-sensor-node
if pkg_ok i2c_sensor_node; then
  kicad-cli pcb export pos --format csv --units mm \
    --output /tmp/opencode/i2c_raw3.csv \
    qualification/class-a/i2c-sensor-node/kicad/i2c_sensor_node.kicad_pcb 2>&1 | grep -v "image handler" | tail -n 1
  python3 /tmp/opencode/jlc_cpl.py \
    qualification/class-a/i2c-sensor-node/kicad/i2c_sensor_node.kicad_pcb \
    /tmp/opencode/i2c_raw3.csv qualification/class-a/i2c-sensor-node/fab/cpl.csv
fi

# ---------- irrigation + multirail: JLC CPL + curated BOM restore ----------
for spec in "irrigation_controller class-a/irrigation-controller" "multirail_compute_node class-c/multirail-compute-node"; do
  set -- $spec
  if pkg_ok "$1"; then
    kicad-cli pcb export pos --format csv --units mm \
      --output /tmp/opencode/cpl_$1.csv \
      qualification/$2/kicad/$1.kicad_pcb 2>&1 | grep -v "image handler" | tail -n 1
    python3 /tmp/opencode/jlc_cpl.py \
      qualification/$2/kicad/$1.kicad_pcb \
      /tmp/opencode/cpl_$1.csv qualification/$2/fab/cpl.csv
    cp "$OUT/$1/curated_$1.bom.csv" "qualification/$2/fab/bom.csv"
    echo "curated BOM + JLC CPL restored for $1"
  fi
done

# ---------- din-io: generic + patch_models + STEP/renders from patched pcb ----------
if pkg_ok din_io; then
  scripts/package_board.sh qualification/class-d/din-io "$OUT/din_io" din_io 2>&1 | grep -v "image handler" | tail -n 1
  $KPY qualification/class-d/din-io/models/patch_models.py \
    qualification/class-d/din-io/kicad/din_io.kicad_pcb 2>&1 | tail -n 1
  kicad-cli pcb export step --output qualification/class-d/din-io/models/din_io.step \
    qualification/class-d/din-io/kicad/din_io.kicad_pcb 2>&1 | grep -v "image handler" | tail -n 1
  for v in "top --side top" "bottom --side bottom"; do set -- $v
    kicad-cli pcb render --side $2 --output qualification/class-d/din-io/images/$1.png \
      qualification/class-d/din-io/kicad/din_io.kicad_pcb 2>&1 | grep -c Successfully
  done
  kicad-cli pcb render --side top --rotate "-45,0,45" \
    --output qualification/class-d/din-io/images/angled.png \
    qualification/class-d/din-io/kicad/din_io.kicad_pcb 2>&1 | grep -c Successfully
fi

# ---------- rtd-afe: generic kicad/fab + scratch-copy STEP/renders ----------
if pkg_ok rtd_afe; then
  scripts/package_board.sh qualification/class-b/rtd-afe "$OUT/rtd_afe" rtd_afe 2>&1 | grep -v "image handler" | tail -n 1
  B=qualification/class-b/rtd-afe
  mkdir -p /tmp/opencode/rtd_scratch2
  cp $B/kicad/rtd_afe.kicad_pcb /tmp/opencode/rtd_scratch2/
  $KPY - <<'EOF' 2>&1 | grep -v "image handler" | tail -n 1
import pcbnew, os
p = '/tmp/opencode/rtd_scratch2/rtd_afe.kicad_pcb'
board = pcbnew.LoadBoard(p)
models = '/home/rodneyosodo/code/absmach/synth/qualification/class-b/rtd-afe/models'
want = {
 'USB_C_Receptacle_HRO_TYPE-C-31-M-12.step',
 'Texas_RHB0032M_VQFN-32-1EP_5x5mm_P0.5mm_EP2.1x2.1mm.step',
 'QFN-60-1EP_7x7mm_P0.4mm_EP3.4x3.4mm.step',
}
n = 0
for fp in board.GetFootprints():
    ms = fp.Models()
    rebuilt, touched = [], False
    for m in ms:
        base = os.path.basename(m.m_Filename)
        if base in want and os.path.exists(os.path.join(models, base)):
            nm = pcbnew.FP_3DMODEL()
            nm.m_Filename = os.path.join(models, base)
            nm.m_Offset = m.m_Offset
            nm.m_Scale = m.m_Scale
            nm.m_Rotation = m.m_Rotation
            rebuilt.append(nm)
            touched = True
        else:
            rebuilt.append(m)
    if touched:
        ms.clear()
        for nm in rebuilt:
            ms.push_back(nm)
        n += 1
pcbnew.SaveBoard(p, board)
print('rtd scratch mapped:', n)
EOF
  kicad-cli pcb export step --output $B/models/rtd_afe.step \
    /tmp/opencode/rtd_scratch2/rtd_afe.kicad_pcb 2>&1 | grep -v "image handler" | tail -n 1
  kicad-cli pcb render --side top --output $B/images/top.png \
    /tmp/opencode/rtd_scratch2/rtd_afe.kicad_pcb 2>&1 | grep -c Successfully
  kicad-cli pcb render --side bottom --output $B/images/bottom.png \
    /tmp/opencode/rtd_scratch2/rtd_afe.kicad_pcb 2>&1 | grep -c Successfully
  kicad-cli pcb render --side top --rotate "-45,0,45" --output $B/images/angled.png \
    /tmp/opencode/rtd_scratch2/rtd_afe.kicad_pcb 2>&1 | grep -c Successfully
fi
echo REPACKAGE_DONE
