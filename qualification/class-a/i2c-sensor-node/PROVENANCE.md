# From prompt to PCB

The board is the output of an agent driving `synth mcp` from a prompt, followed by searches and scripts that drive the same MCP tools and Synth's exporter. This file is the record of that path. [`reproduce/`](reproduce/) is supplemental tooling that rebuilds the exports from the committed source; it is not the evidence that the board was made this way.

## The prompt and the agent trace

| | |
|---|---|
| Prompt | [`agent-run/prompt.md`](agent-run/prompt.md), exactly as given to the agent run `c2a4` |
| Tool-call trace | [`agent-run/tool-calls.md`](agent-run/tool-calls.md): every call of that run, in order (41 calls: `synth_export`, `synth_validate`, `synth_describe_placement`, `synth_place_with_hints`, and file reads and edits of the source and sidecar); `allow_incomplete` was never passed |
| Later steps | the compaction, the placement-advice and release searches, the THT-to-SMD spot search and the sidecar edits are scripts in [`agent-run/tools/`](agent-run/tools/) that drive `synth mcp` (`compact_drive.py`, `make_room_search_pcv.py`, `apply_advice_par6_pcv.py`, `describe_pl.py`) or the sidecar (`set_pos.py`, `tht_fix_spot.py`, `pcb2sidecar.py`); [`agent-run/exports.md`](agent-run/exports.md) records the three final exports |

## Versions

| | |
|---|---|
| Synth, agent run | commit `cfec42751ffd898cd4425322247e56b77951ed0e`, an earlier build of the Synth work that was later merged as pull requests #370, #388 and #394; the prompt and trace in `agent-run/` are the ones of that run |
| Synth, final exports | commit `0ceb7b8071d40edadc0fff36584922d6f8c3f917` of `absmach/synth` (`upstream/main`, the merge of Synth pull request #388, with #370 and #394 before it). `synth --version` prints `synth-cli 0.1.1`; `synth mcp --stdio` is the same binary |
| KiCadRoutingTools | `9399bfb29e072bfe60b10d9cdae20c274fc2a17a` |
| KiCad | 10.0.6 (library tables for DRC and ERC) |

## Placement

The sidecar is the 97 % scale of the previous sidecar, made by `synth_compact_layout` (scale mode, step 970, driven by [`agent-run/tools/compact_drive.py`](agent-run/tools/compact_drive.py)) and then exported through the release gates. On the build before the final one that attempt failed at two pads of U2; on the final build (`0ceb7b80`) the router's retry with the perimeter package fanned out routed it, and the export released with 0 DRC errors and 0 unconnected items.

## Inputs

- Source and sidecar: [`i2c_sensor_node.synth`](i2c_sensor_node.synth) and [`i2c_sensor_node.placement.layout.toml`](i2c_sensor_node.placement.layout.toml).
- User registry: [`reproduce/user-registry/`](reproduce/user-registry/), the parts the exports ran with.

## Generated artifacts and hashes

The README's reproducibility table has the first ten characters of SHA-256 of each exported file for the three exports. The routed board file carries random ids from the router and KiCad, so its three raw hashes differ and are compared after masking those ids; the schematic, project, symbol, BOM, placement and un-routed board files are byte-identical, and the Gerber, drill and job files differ in the creation time in their headers, so they are compared by a content hash with that time masked. The Gerber content hash is in [`fab/GERBER_CONTENT_SHA256`](fab/GERBER_CONTENT_SHA256) and the file hashes in [`fab/SHA256SUMS`](fab/SHA256SUMS).

## Validation commands and results

| Command | Result file |
|---|---|
| The `synth_export` tool of `synth mcp --stdio` on the source and sidecar, three times into empty directories ([`agent-run/tools/mcp_export.py`](agent-run/tools/mcp_export.py) makes the call and records it) | [`export/`](export/), with `i2c_sensor_node.routing.json`; the three recorded sessions are in [`agent-run/mcp-final-export/`](agent-run/mcp-final-export/) |
| [`agent-run/tools/library_check.sh`](agent-run/tools/library_check.sh): `kicad-cli pcb drc --refill-zones --severity-all` and `kicad-cli sch erc --severity-all` with the footprint and symbol library tables configured ([`reports/fp-lib-table`](reports/fp-lib-table), [`reports/sym-lib-table`](reports/sym-lib-table)); [`agent-run/tools/footprint_diff.py`](agent-run/tools/footprint_diff.py) compares each footprint DRC reports as differing with its library file | [`reports/kicad_drc.json`](reports/kicad_drc.json), [`reports/kicad_erc.json`](reports/kicad_erc.json), [`reports/footprint_diff.txt`](reports/footprint_diff.txt) |
| [`reproduce/compare_exports.py`](reproduce/compare_exports.py) on the three exports | the hash table in the README |
| [`agent-run/tools/fab_package.sh`](agent-run/tools/fab_package.sh) | [`fab/`](fab/) |

## Re-checks of 2026-12-08

These change no Gerber, drill or BOM file; the Gerber content hash stays `daa736de85`.

| Step | Command | Result file |
|---|---|---|
| CPL corrected for JLCPCB | `fab_package.sh` now writes the CPL through [`agent-run/tools/jlc_cpl.py`](agent-run/tools/jlc_cpl.py). For the committed CPL: `kicad-cli pcb export pos --format csv --units mm --side both --exclude-dnp -o pos_raw.csv export/i2c_sensor_node.kicad_pcb` (KiCad 10.0.8; its rows equal the previous CPL's position and rotation), then `python3 agent-run/tools/jlc_cpl.py export/i2c_sensor_node.kicad_pcb pos_raw.csv fab/i2c_sensor_node_cpl.csv` | [`fab/i2c_sensor_node_cpl.csv`](fab/i2c_sensor_node_cpl.csv), [`fab/SHA256SUMS`](fab/SHA256SUMS) |
| JLCPCB DFM, BOM match and placement preview | jlcdfm.com, no order placed | [`dfm/README.md`](dfm/README.md) |
| DRC and ERC on KiCad 10.0.8 | `KICAD10_FOOTPRINT_DIR=/usr/share/kicad/footprints KICAD10_SYMBOL_DIR=/usr/share/kicad/symbols bash agent-run/tools/library_check.sh export i2c_sensor_node <out>` | [`reports/kicad_drc_10.0.8.json`](reports/kicad_drc_10.0.8.json), [`reports/kicad_erc_10.0.8.json`](reports/kicad_erc_10.0.8.json): the same findings as the 10.0.6 reports |
| STEP and renders | `kicad-cli pcb export step --force --no-dnp -o models/i2c_sensor_node.step export/i2c_sensor_node.kicad_pcb`; `kicad-cli pcb render --side top --quality high -o images/top.png …` (also `--side bottom`, and `--side top --rotate -35,0,35` for `angled.png`) | [`models/`](models/), [`images/`](images/) |
| Bring-up and mechanical-fit plan | written from the source's pin and strap notes | [`reports/bring_up.md`](reports/bring_up.md) |
| Qualification gate | | [`qualification.json`](qualification.json) |
