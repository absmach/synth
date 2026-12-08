# From prompt to PCB

This revision is the result of the review request on
[`absmach/synth#386`](https://github.com/absmach/synth/pull/386): make every
part carry a 3D model, keep only notable text on the silkscreen, put the USB-C
receptacle on the edge like the other connectors, compact the board, and
resolve the review comment about the unrouted board, missing evidence, BOM
reconciliation and prompt-to-PCB provenance.

## Prompt and run record

| | |
| --- | --- |
| Prompt | [`agent-run/prompt.md`](agent-run/prompt.md), the request and the engineering brief for this revision |
| Tool-call record | [`agent-run/tool-calls.md`](agent-run/tool-calls.md) |
| Export trace | [`agent-run/mcp-final-export/export-1.trace.json`](agent-run/mcp-final-export/export-1.trace.json): `synth_export` over `synth mcp --stdio`, with the server identity, request, response summary, elapsed time and SHA-256 of all 21 files written |
| Export record | [`agent-run/exports.md`](agent-run/exports.md) |

The source, placement and generated artifacts are one chain: the final
`export/` directory was written by the recorded MCP call, `kicad/` is that
exported board with only the portable 3D-model paths and the CH340C V3 pin
type patched by the committed scripts, and DRC, ERC, fabrication files,
images and STEP are generated from `kicad/`.

## Versions

| | |
| --- | --- |
| Synth | `synth` 0.1.7, release build of commit `99615683` on this branch: `main` at `3018bcf9` plus the ground-fence via fix. The export trace's `server.version` and `export/evidence.json`'s `tool_version` (both `0.1.7`) are this build. No Synth source changed after that commit; the later commits on the branch touch only this package |
| Router | KiCadRoutingTools `v0.24.2` (`ebc832a`), Python 3.14 |
| KiCad | 10.0.8 (`/usr/share/kicad`), which ran DRC, ERC, the fabrication outputs, images and STEP. The trace's `kicad_version` of `10.0.5` is the file format Synth writes, a constant in Synth, not the installed KiCad |
| Fab profile | `jlcpcb`, 4 layers, 1.6 mm |

## Inputs

- Source: [`i2c_sensor_node.synth`](i2c_sensor_node.synth)
- Schematic layout: [`i2c_sensor_node.schematic.layout.toml`](i2c_sensor_node.schematic.layout.toml)
  (forces the SWD/boot nets to labels so the exported schematic cannot join
  two nets through a shared wire).
- Package registry: [`user-registry/`](user-registry/) (silk visibility and
  the CH340C V3 pin model). All other parts resolve from the shipped registry.
- Local 3D models: [`models/`](models/).

There is no PCB placement sidecar. The export uses Synth's own placement and
compaction, which is deterministic for this source. That is why the committed
board can be regenerated without an authored floorplan.

## Commands

```sh
export SYNTH_USER_REGISTRY_DIR="$PWD/user-registry"
synth validate i2c_sensor_node.synth

python3 agent-run/tools/mcp_export.py "$PWD" /path/to/synth "$PWD/export" \
  "$PWD/agent-run/mcp-final-export/export-1.trace.json"

# kicad/ is a copy of export/ with portable model paths and the V3 pin type.
python3 models/patch_models.py kicad/i2c_sensor_node.kicad_pcb
python3 agent-run/tools/patch_v3_pin.py \
  kicad/i2c_sensor_node.kicad_sym kicad/i2c_sensor_node.kicad_sch

KICAD10_FOOTPRINT_DIR=/usr/share/kicad/footprints \
KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols \
kicad-cli pcb drc --format json --severity-all --refill-zones \
  --schematic-parity -o reports/kicad_drc.json kicad/i2c_sensor_node.kicad_pcb
# The router ends one +3V3 segment past the via it joins (track_dangling):
# cut that overrun back to the via centre, then re-run the same DRC.
/usr/bin/python3 agent-run/tools/trim_dangling.py \
  kicad/i2c_sensor_node.kicad_pcb reports/kicad_drc.json
KICAD10_FOOTPRINT_DIR=/usr/share/kicad/footprints \
KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols \
kicad-cli pcb drc --format json --severity-all --refill-zones \
  --schematic-parity -o reports/kicad_drc.json kicad/i2c_sensor_node.kicad_pcb
KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols \
kicad-cli sch erc --format json --severity-all \
  -o reports/kicad_erc.json kicad/i2c_sensor_node.kicad_sch

bash agent-run/tools/fab_package.sh "$PWD"
```

`fab_package.sh` splits the drill files into PTH and NPTH and writes
`fab/cpl.csv` through `agent-run/tools/jlc_cpl.py`, which corrects KiCad's
rotations and connector origins for JLCPCB's part library. The JLCPCB DFM
check of the result is in [`dfm/README.md`](dfm/README.md).

Images and STEP:

```sh
cd kicad
kicad-cli pcb render --side top --quality high -o ../images/top.png i2c_sensor_node.kicad_pcb
kicad-cli pcb render --side bottom --quality high -o ../images/bottom.png i2c_sensor_node.kicad_pcb
kicad-cli pcb render --side top --rotate -35,0,35 --quality high -o ../images/angled.png i2c_sensor_node.kicad_pcb
kicad-cli sch export pdf -o ../images/schematic.pdf i2c_sensor_node.kicad_sch
kicad-cli pcb export step --force --subst-models --no-dnp \
  -o ../models/i2c_sensor_node.step i2c_sensor_node.kicad_pcb
```

## Evidence

- Route/release verdict: `export/evidence.json` (`READY`), `export/i2c_sensor_node.quality.json`.
- DRC: `reports/kicad_drc.json`; dispositions in `reports/drc_dispositions.md`.
- ERC: `reports/kicad_erc.json`; dispositions in `reports/erc_dispositions.md`.
- JLCPCB DFM, BOM match and placement preview: `dfm/README.md`.
- BOM/CPL reconciliation: `reports/bom_reconciliation.csv` (87 BOM rows, 74 CPL matches, 13 mechanical, 0 unmatched).
- File hashes: [`SHA256SUMS`](SHA256SUMS), [`fab/SHA256SUMS`](fab/SHA256SUMS),
  [`fab/GERBER_CONTENT_SHA256`](fab/GERBER_CONTENT_SHA256).

`export/` is the raw MCP output. `kicad/` is the same routed board after the
two committed post-export patches; the copper, pads, zones and outline are
unchanged.
