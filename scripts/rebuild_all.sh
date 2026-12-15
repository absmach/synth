#!/usr/bin/env bash
# rebuild_all.sh — re-export every shippable qualification board end to end:
#   synth export-kicad -> package_board.sh -> per-board fixups
#   (3D model mapping, JLC CPL correction, curated BOM restore, rtd scratch renders)
# Run from the repo root. Boards that fail export keep their committed package;
# the failure is recorded in the log. KRT checkout must be the CI pin (ebc832a).
set -u
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
OUT=/tmp/opencode/rebuild
rm -rf "$OUT"; mkdir -p "$OUT"

UR_BLE=qualification/class-b/ble_node/reproduce/user-registry
UR_PROT=qualification/class-a/protected-power-entry/reproduce/user-registry

do_board() { # stem, srcdir, synth, [user-registry]
  local stem=$1 dir=$2 synth=$3 ur=${4:-}
  local out=$OUT/$stem; rm -rf "$out"; mkdir -p "$out"
  echo "=== $stem ==="
  # reference pcb for 3D model mapping (committed state, pre-overwrite)
  cp "qualification/$dir/kicad/$stem.kicad_pcb" "$out/ref_$stem.kicad_pcb" 2>/dev/null || true
  # curated BOM backup (irrigation, multirail)
  cp "qualification/$dir/fab/bom.csv" "$out/curated_$stem.bom.csv" 2>/dev/null || true
  if [ -n "$ur" ]; then
    cargo run -q --bin synth -- export-kicad "qualification/$dir/$synth" --out "$out" \
      --pnp --router kicad-routing-tools --user-registry "$ur" > "$OUT/$stem.log" 2>&1
  else
    cargo run -q --bin synth -- export-kicad "qualification/$dir/$synth" --out "$out" \
      --pnp --router kicad-routing-tools > "$OUT/$stem.log" 2>&1
  fi
  echo "EXIT($stem):$?" | tee -a "$OUT/$stem.log"
  grep -h "^routed\|validation_failed\|review_required" "$OUT/$stem.log" | head -n 2
}

do_board buck class-b/buck buck.synth
do_board i2c_sensor_node class-a/i2c-sensor-node i2c_sensor_node.synth
do_board rtd_afe class-b/rtd-afe rtd_afe.synth
do_board estop_baseline class-d/estop-negative estop_baseline.synth
do_board din_io class-d/din-io din_io.synth
do_board irrigation_controller class-a/irrigation-controller irrigation_controller.synth
do_board multirail_compute_node class-c/multirail-compute-node multirail_compute_node.synth
do_board ice40_hdmi_node class-c/ice40-hdmi-node ice40_hdmi_node.synth
do_board ice40_sdram_node class-c/ice40-sdram-node ice40_sdram_node.synth
do_board ice40_bga_node class-c/ice40-bga-node ice40_bga_node.synth
echo REBUILD_EXPORTS_DONE
