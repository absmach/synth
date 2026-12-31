# Working with the KiCad projects Synth imports and exports

Synth hands you a complete KiCad project, and it accepts one too. This guide covers both directions: bringing an existing board into reviewable source, and what to do with the project Synth exports — the validation gates to run, how parts and BOM data stay trustworthy, reviewing the PCB, generating fabrication outputs, inspecting Gerbers, panelizing, and producing product renders.

It is written for engineers and for coding agents, whether you drive Synth through the CLI (`synth validate`, `synth import kicad`, `synth export-kicad`, …) or the MCP server (`synth_validate`, `synth_import_project`, `synth_export`, …).

## Bringing an existing KiCad project in

The import is the reverse of the export: a `.kicad_pcb` becomes reviewable `.synth` source, and a normal export turns it back into a board.

```console
$ synth import kicad old-board.kicad_pcb --out imported/ --sch old-board.kicad_sch
imported 24 parts (22 matched, 2 generated), 17 nets, 4 layers -> imported/old-board.synth
report: imported/old-board.import-report.json
```

The same import is the MCP tool `synth_import_project` (`board_path`, optional `sch_path`, `out_dir`, optional `registry_path` / `user_registry`). Both surfaces call one function and return the same report.

### Inputs

| File | Required | What it adds |
| --- | --- | --- |
| `<board>.kicad_pcb` | yes | Parts, nets, footprint positions/rotations/sides, outline, layer count, keepouts | 
| `<board>.kicad_sch` | no | Sheet groups, symbol MPN/LCSC properties, no-connects, power nets |
| `<board>.kicad_pro` | read when present | Net classes: width, clearance, via geometry, membership |
| `<board>.kicad_dru` | read when present | Custom DRC rules; see `W-SYNTH-KICAD-103` for what could not be mapped |

Without a schematic the import still succeeds and the report says the source has no groups. A malformed or non-PCB file is refused with `E-SYNTH-KICAD-101`; it is never imported as an empty board.

### Output

```
imported/
  old-board.synth                    ← the source you edit from now on
  old-board.placement.layout.toml    ← imported footprint positions, rotations and sides
  old-board.copper.toml              ← imported tracks, arcs, vias and zones (versioned)
  old-board.import-report.json       ← every part, match, skipped object and diagnostic
  parts/                             ← only when a part was generated and no user registry is configured
```

The import refuses to write into a non-empty directory (`E-SYNTH-KICAD-102`). Nothing is overwritten and no existing project is merged into.

Only the KiCad 6+ `(footprint …)` board format is read. A KiCad 5 board (`(module …)`), a truncated file or a board with no footprints is refused with `E-SYNTH-KICAD-101` rather than imported as an empty project. Outlines drawn with lines, rectangles, arcs, polygons and circles on `Edge.Cuts` are read; a non-rectangular outline is carried in the placement sidecar, and a missing or unclosed outline is reported.

### Parts

Each footprint is matched to a registry part by LCSC number, then MPN, then footprint plus value, then footprint alone. A footprint the registry does not know becomes a generated, unverified Tier-2 part whose pins are named after its pads (`p1` is pad 1). Its kind comes from the reference designator where that is telling (`C1` with two pads is a capacitor, whatever land it sits on) and from the footprint's name otherwise. Generated parts are listed in the report and report `W-SYNTH-PART-UNVERIFIED` until a person reviews them, exactly like parts from `synth part import kicad`. They are written to `--user-registry` (CLI) or `user_registry` (MCP), or to `SYNTH_USER_REGISTRY_DIR`; only when neither is configured do they land in `<out>/parts`, and the report gives the path so the next command can be told where to look.

A board made outside Synth keeps its own footprints, and KiCad's library does not carry them. The board embeds a full copy of each, so the import writes that copy as a real `.kicad_mod` under `<user registry>/footprints/`, where the export resolves it like any other footprint; a stock footprint still comes from KiCad's own library. The report lists every copy under `written_footprints`, two parts that share a footprint share one copy, and re-importing reuses it instead of adding a numbered one. The user registry is shared by every import, so the import writes outside `--out` and never rewrites a file another board wrote: a copy (or generated part) already there is reused only when it is byte-identical, and otherwise this board's goes under the next numbered name (`tex_socket_3_2`), which its generated part names. For the same reason, a part matched by footprint alone is not reused when its footprint copy holds other pads than this board's. Only a copy that could not be written raises `W-SYNTH-KICAD-106`, and the export then refuses that part rather than guessing its pads.

A class-scoped custom DRC rule is mapped onto the net class it names. If no net belongs to that class, the rule cannot fire and the report says so; a rule whose condition is anything other than `A.NetClass == 'NAME'`, or whose constraint is not clearance or track width, is reported rather than guessed.

### Copper: kept, dropped, and validated

A supply whose zones cover at least half the board on an inner layer comes across as a plane: the net gets a class of its own (`+5V plane`) that declares `plane` and names the layer, with the widths of the class it was in. Without that the export would pour ground there. Ground needs no declaration. A net class given by a pattern (`*` and `?`) is resolved to the nets it names.

The import names no manufacturer, so the board keeps its own manufacturing limits: the design rules of its `.kicad_pro` (`board.design_settings.rules`) come across as a `limits` block.

```synth
limits {
  min_trace_width 0.1mm
  min_clearance 0.125mm
  min_via_diameter 0.4mm
  min_drill 0.2mm
  min_annular_ring 0.1mm
  min_pth_annular_ring 0.1mm
  min_hole_clearance 0.25mm
  min_edge_clearance 0.5mm
}
```

| KiCad design rule | Limit written |
| --- | --- |
| `min_track_width` | `min_trace_width` |
| `min_clearance` | `min_clearance` |
| `min_via_diameter` | `min_via_diameter` |
| `min_through_hole_diameter` | `min_drill` |
| `min_via_annular_width` | `min_annular_ring` and `min_pth_annular_ring` (KiCad has one ring minimum for vias and part holes) |
| `min_hole_clearance` | `min_hole_clearance` |
| `min_copper_edge_clearance` | `min_edge_clearance` |

These limits hold for the exported project and rule file, the router and every check, whether they are stricter or looser than the default profile's; `jlc-standard` supplies only what the project does not state. A rule that is zero or absent is not written. The report lists what was written under `limits`. Rules Synth has no limit for (`min_hole_to_hole`, `min_microvia_diameter`, `min_microvia_drill`, `min_connection`) are reported and stay in KiCad.

KiCad lets copper go below a rule and reports it only in DRC, so a board can state a 0.3 mm hole and carry vias or part holes drilled 0.2 mm. The import compares each stated limit with the board's own copper: via diameter, via and part-hole drills, via and PTH-pad annular rings, and track width. It never picks between the two. The limit is written exactly as stated, and each one the board breaks is reported as `W-SYNTH-KICAD-110` with the stated value, the smallest value found and how many items are below the limit. The report lists them under `limit_mismatches`, and the source shows both ways to settle it beside the limit:

```synth
limits {
  min_drill 0.3mm
  // W-SYNTH-KICAD-110: 853 via(s) on the board are below this limit, the smallest 0.2mm.
  // Either change the line above to:  min_drill 0.2mm
  // or keep it and add, after this block:  override "drill_out_of_range" "min_drill 0.2mm" "<why the board is right>"
}
```

Changing the limit holds the whole board to the smaller size, new copper included. Keeping it and writing the `override` accepts the copper that is there, down to that size, and holds everything drawn afterwards to the stated limit. The owner writes the override, with a reason; the import never does, and no tool may add it. Until one of the two is done the stated limit holds, so the board check reports that copper and a net class asking for the smaller size is `E-SYNTH-PROCESS-003`. See [W-SYNTH-KICAD-110](diagnostics/W-SYNTH-KICAD-110.md).

A net class that asks for less than a stated limit, where no copper on the board is that small, is raised to the limit and reported (`W-SYNTH-KICAD-103`).

**Limits inside a named area.** A board may relax its limits in one place with a custom rule on a named rule area, most often under a ball grid:

```
(rule "clearance under FPGA and DDR"
	(constraint clearance (min 0.1mm) )
	(condition "A.intersectsArea('underFPGA') || B.intersectsArea('underFPGA') || A.intersectsArea('underDDR') || B.intersectsArea('underDDR')" )
)
(rule "via limits under FPGA"
	(constraint hole_size (min 0.2mm) )
	(constraint via_diameter (min 0.4mm) )
	(condition "A.Type == 'Via' && A.intersectsArea('underFPGA')" )
)
```

The import reads every rule area that has a name and forbids nothing, and imports only area rules whose condition matches the constraint's scope: pairwise `clearance` needs `A.intersectsArea('X') || B.intersectsArea('X')`; unary `track_width` needs an A-side intersection; `hole_size`, `via_diameter` and `annular_width` need an A-side intersection explicitly restricted to `A.Type == 'Via'`. `enclosedByArea` means full containment, so it is not treated as an intersection; the legacy `insideArea` predicate is also left unmapped rather than assumed equivalent. Each area is written as an `area` with its outline, its layers where it is not on all of them, and the limits of the rules that name it:

```synth
area "underFPGA" {
  polygon (138.72782mm, 206.274395mm) (163.52782mm, 206.274395mm) (163.52782mm, 230.474395mm) (138.72782mm, 230.474395mm)
  limits {
    min_clearance 0.1mm
    min_via_diameter 0.4mm
    min_drill 0.2mm
  }
}
```

| Constraint (`min`) | Area limit |
| --- | --- |
| `clearance` | `min_clearance` |
| `hole_size` on a via | `min_drill` |
| `via_diameter` | `min_via_diameter` |
| `track_width` | `min_trace_width` |
| `annular_width` on a via | `min_annular_ring` |

A rule that names several areas gives each of them its limits. A named area no rule refers to is imported with no limits: it is still a place on the board. The report lists the areas under `areas` and counts the rules under `area_rules`.

Nothing of such a rule is dropped in silence. Each of these is reported as `W-SYNTH-KICAD-103` with the rule's name and what was left out:

- a condition that does not match the scope required by its constraints, or uses `enclosedByArea`/`insideArea`: the rule is not imported;
- a rule held to some layers (`(layer outer)`) or one that only warns (`(severity warning)`): not imported, since an area's limits hold on all its layers and fail the board;
- a constraint an area has no limit for (`diff_pair_gap`, `length`), or the `max` or `opt` of one it has: left out, and the rest of the rule is imported;
- a rule that names an area the board does not have as a rule area;
- a second rule area of a name already read.

An area's limits hold for copper with any part in it, which is what `intersectsArea` asks. For a clearance, either item of the pair may intersect the area. Via drill and annular limits are emitted for vias only; KiCad's corresponding constraints also cover plated through-hole pads, which Synth areas do not override.

The check of the board's own copper against its limits (`W-SYNTH-KICAD-110`) judges each via and track by the limit that holds where it lies. A via drilled 0.2 mm inside an area whose rule allows 0.2 mm breaks nothing, under a board-wide 0.3 mm. Copper below an area's own limit is reported with the area's name. See [limits inside an area](manufacturing-limits.md#limits-inside-an-area) for how the areas are exported again.

To build the board somewhere else, add `manufacturer "…"`; the manufacturer's limits then hold and `W-SYNTH-PROCESS-002` names each imported limit that is looser. The limits can also be moved into a named definition in a file of their own. See [manufacturing limits](manufacturing-limits.md).

Tracks, arcs, vias and zones (with their fills) are read into `<board>.copper.toml`, a versioned sidecar keyed by net name, with a snapshot of every part and pad the copper was taken against. Each item is kept as the KiCad block it came from, so a re-export writes the board's own geometry — arc tracks stay arcs, a via that spans the top copper to an inner layer still spans it, and a pour keeps its filled polygons.

A normal export (`synth export-kicad`, `synth_export`) finds the sidecar beside the source, merges it into the exported `.kicad_pcb`, and reports `copper.kept` / `copper.dropped` with per-kind counts. An unchanged import keeps everything and drops nothing. Copper on a net is kept only while that net still has the same pads and every part on it is in the same place, on the same side, at the same rotation; copper on a moved, removed or re-netted part is dropped, so the board never carries stale copper. The un-routed export is preserved as `<board>.synth.kicad_pcb`.

Imported copper is not trusted because it came from the board: it passes the same independent validation as an engine-routed board — topology against the un-routed export, connectivity re-derived from the copper, and `kicad-cli pcb drc` with zones refilled. A short, an open net or a DRC error blocks a release export exactly as it would after routing; the routing run record names the engine as `imported`. A sidecar whose `version` this Synth does not know is refused with `E-SYNTH-KICAD-107` rather than read as though its fields meant the current version.

The round-trip gate is `crates/synth-cli/tests/kicad_roundtrip_gate.rs`, and CI runs it on every checked-in qualification board: import, export unchanged, and compare the reference designators, the pad-to-net map, the positions and rotations, the copper geometry, and the `kicad-cli pcb drc` verdict with the original. To run it against boards Synth did not write, point `SYNTH_EXTERNAL_BOARDS` at a directory (`/usr/share/kicad/demos`, a checkout of your own boards) and run the external test; a failure there names the board and what differed, and is not part of the release gate.

### What is not imported yet

3D models are not imported. Symbol-level schematic content is only used for groups and properties; the schematic is not rewritten. Everything else in the board — netlist, parts, settings, stackup, DRC rules, keepouts and copper — now comes across.

### The import report is the handover

Read `<board>.import-report.json`. It lists the part-to-registry mapping (`lcsc`, `mpn`, `footprint_value`, `footprint`, `generated`), the files written, and one entry per skipped or approximated object: an unmatched pad, a net with no pad, a rule area approximated by a circle, an unmapped netclass pattern, a net-class via raised to the assumed process floor, a footprint rotation snapped to a quarter turn. Each entry carries a `W-SYNTH-KICAD-*` code with a page under `docs/diagnostics/`. An entry that matters is a review item; the rest is Synth being explicit about what it can and cannot express.

## Before you touch anything: what you own and what Synth owns

This is the one section to read even if you skip the rest. Almost every confusing problem downstream traces back to editing a file Synth regenerates.

```
board.synth   ← the ONLY thing you edit
   │  synth export-kicad
   ├── board.kicad_sch / .kicad_sym / .kicad_pro   ← build artifacts
   ├── board.kicad_pcb                             ← build artifacts
   └── bom.csv                                     ← build artifact
board.schematic.layout.toml   ← optional sheet-position overrides (sidecar)
board.placement.layout.toml   ← optional board-position overrides (sidecar)
```

> [!IMPORTANT]
> There are **two** layout sidecars, with the same schema but different coordinate spaces, and mixing them silently misplaces parts: `<design>.schematic.layout.toml` holds sheet millimetres (where a part sits on the page), and `<design>.placement.layout.toml` holds board millimetres (where a footprint sits on the PCB). The older shared `<design>.synth.layout.toml` is deprecated — it is still _read_ as a fallback for placement, so pre-split boards keep their positions, but new overrides are never written there. Do not create one.

> [!CAUTION]
> **Never hand-edit generated files.** They are byte-deterministic re-exports, so any manual edit is silently destroyed on the next export — and it breaks the stable-diff guarantee in the meantime. Connectivity, values, part numbers, DNP decisions: all of these belong in the `.synth` source.

So when you want to change something, here is where that change goes:

| To change…                                | Edit this                                                          | Not this                        |
| ----------------------------------------- | ------------------------------------------------------------------ | ------------------------------- |
| Connectivity, values, part numbers, DNP   | the `.synth` source                                                | the `.kicad_sch`                |
| Electrical-rule severities and thresholds | `board.synth.erc.toml`                                             | rule code                       |
| Symbol positions on the sheet             | `<design>.schematic.layout.toml`, or `synth_mutate_layout`         | coordinates in the `.kicad_sch` |
| Footprint positions on the board          | `<design>.placement.layout.toml`, or `synth_write_layout_override` | coordinates in the `.kicad_pcb` |
| A part's MPN, LCSC code, or footprint     | `registry/parts/*.synth.toml`, or the `value` statement            | fields on the symbol            |
| Whether a power net gets a plane          | `netclass "PWR" { plane }` in the source                           | zones in the `.kicad_pcb`       |

A few notes on the rows above:

- **The ERC sidecar is optional.** Add `board.synth.erc.toml` beside the design to override the pin-type conflict table and the deeper-check thresholds. Leave it absent and you get the defaults.
- **Sourcing data lives in the registry, not in the drawing.** Each `registry/parts/*.synth.toml` carries `mpn`, `lcsc_pn`, footprint and provenance. The exporter stamps hidden `MPN` and `LCSC` fields onto every schematic instance and mirrors them into `bom.csv`, so fixing the registry fixes every downstream artifact at once.

### Two gates, not one

Synth's 80+ `E-SYNTH-*` rules run **before** export. `kicad-cli sch erc` validates the exported artifact **after**. Both must be clean before anything ships — see the gate order in §1.

> [!IMPORTANT]
> **A check that could not run is not a check that passed.** When `kicad-cli` is missing, unsupported, too slow, or writes a report Synth cannot read, that stage is reported as `unknown`, together with the tool, its version, the exact command, its stderr, and a machine-stable reason. `unknown` blocks any command that asked for verification, and `--force` does not override it.

A plain `synth export-kicad` is the one exception: it records the `unknown` and still writes the project, because that output claims nothing about having been verified. To capture the evidence, use `--verification-report FILE`, or read `stages.manufacturing.native` from `synth check --fab --json`.

### Reading the DRC line

A DRC run that finished is reported by its real counts. After the export, `synth export-kicad` prints `errors N, unconnected pads N, warnings N`. The three mean different things:

| Count                | What it is                                                                                                                                                                     | Does it fail the export? |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------ |
| **errors**           | KiCad rule violations, listed one by one                                                                                                                                       | Yes                      |
| **unconnected pads** | The report's separate `unconnected_items` list: pads that belong to a net but have no copper path yet — an incomplete route, which still exports so it can be finished by hand | Only in release mode     |
| **warnings**         | Advisory findings that are not rule violations                                                                                                                                 | No                       |

The line ends with `Zero-DRC gate clean` only when all three are zero.

Errors and unconnected pads both make the `kicad_drc` stage `fail`, with the counts in its `detail`. Note one asymmetry worth knowing if you consume the JSON: that stage's `violations` count is errors **plus** unconnected pads, while `NativeDrcOutcome.violations` stays errors only.

> [!WARNING]
> In release mode — `export-kicad --gerbers`/`--drill`/`--step`, or `synth check --fab` — a failed `kicad_drc` stage exits non-zero, and `--force` does not override it. A plain export is more permissive: it still writes the board and exits 0 on unconnected pads, and only errors fail it.

### Plane copper is generated on purpose

> [!NOTE]
> **The exporter emits plane copper, and that is not a layering violation.** For every ground net it floods a zone on the plane layers, and for a `netclass` that declares `plane` it floods the power net too, adding a stitching via beside each of that net's pads reached by a short fanout stub.

That stub is the one signal-layer trace the exporter draws. It is a plane connection, it is regenerated on every export, and it is **not** signal routing for you to "fix" by hand. Change the plane at the source — `netclass "PWR" { plane }` — never in the generated `.kicad_pcb`. 8. **The exporter emits plane copper, and it is not a layering violation.** For every ground net it floods a zone on the plane layers, and for a `netclass` that declares `plane` it floods the power net too, adding a stitching via beside each of that net's pads reached by a short fanout stub. That stub is the one signal-layer trace the exporter draws; it is a plane connection, it is regenerated on every export, and it is not signal routing to be "fixed" by hand. Change the plane at the source — `netclass "PWR" { plane }` — not in the generated `.kicad_pcb`.

On a multilayer board with a single supply plane and no package escape
request, list its inner layers alongside the fanout faces to select them.

```synth
netclass "PWR" {
  plane
  layers "F.Cu" "In2.Cu" "B.Cu"
}
```

This places the supply zone on `In2.Cu` and keeps the remaining ground
pours separate. Naming two inner layers (`"In2.Cu" "In3.Cu"`) floods the
supply on both and on no other inner layer. With several supplies, each
class that names inner layers floods exactly those, unpinned supplies
share the inner layers left over, and a layer no supply takes goes back
to ground. Inner layers reserved for a package's escape routing are never
given to a supply, pinned or not. The KiCad layer table marks each assigned supply layer
as `power`, so tools reading the board can identify it as a plane.

`plane` can name the layers itself, which leaves `layers` to say only where
the net may have tracks. On a ground net this is how a design says where its
ground goes:

```synth
netclass "GND plane" { plane "In1.Cu" }
power "GND" 0v class "GND plane" { U1.GND, C1.p2, C2.p2 }
```

Ground then fills `In1.Cu` and nothing else: both faces stay free for
signals. A ground may name any copper layer, a face included; a supply fills
the inner layers named. Without a list, ground is poured on every layer no
supply takes. `synth import kicad` writes the layers the imported board uses.

---

## 1. Validating the schematic

Work through these gates in order. Each one assumes the previous one is clean, so there is little point running gate 4 while gate 1 is still failing.

| #   | Gate                                                                                     | Command                                                                                                        | Bar                                     |
| --- | ---------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------- | --------------------------------------- |
| 1   | Rule-based ERC (connectivity, decoupling, boot/clock/reset, I²C pull-ups, power shorts)  | `synth validate board.synth`                                                                                   | zero blocking `E-SYNTH-*`               |
| 2   | Value-based ERC (SI-aware magnitudes, e.g. `E-SYNTH-CRYSTAL-001` load-cap mismatch)      | included in gate 1                                                                                             | zero errors; warnings reviewed          |
| 3   | Export                                                                                   | `synth export-kicad board.synth`                                                                               | succeeds without `E-SYNTH-CAPABILITY-*` |
| 4   | KiCad ERC on the artifact                                                                | `kicad-cli sch erc --format report --severity-error --severity-warning --exit-code-violations board.kicad_sch` | **zero errors, zero warnings**          |
| 5   | Aesthetic ERC (power-symbol orientation, crossings, decoupling distance, net-name style) | built into Synth (`E-SYNTH-SCHEM-001..010`)                                                                    | warnings triaged, not ignored           |

`multiple_net_names` is blocking even though KiCad defaults it to warning: two names on one net means the two nets are shorted, which is exactly what the 5 V buck's `VCC_5V`/`FB_5V` merge was on the CM4 carrier. Synth's ERC gate (`run_kicad_erc`) counts it as an error. The raw `kicad-cli` exit code still treats it as a warning, so the gate 4 recipe above agrees with the Synth gate only because it asks for warnings too (`--severity-error --severity-warning --exit-code-violations`); drop `--severity-warning` and a short passes.

Once that chain passes, put it in a project `build.sh` or Makefile and re-run the whole thing after every source change. Because the export is deterministic, this is cheap and the re-runs stay diff-stable — so you get the benefit of a full re-check without the noise.

### Routing is always external

Copper is never generated by Synth. Every export routes through an external engine — FastRoute by default, any other engine on request — and then checks the result independently of what the engine reported about itself. The un-routed export is preserved as `<name>.synth.kicad_pcb` for review.

An explicit router selection keeps the package constraints in force. If a component specifies an escape method or layers, select `--router kicad-routing-tools` or leave the choice automatic. On a board that needs routing, an incompatible external engine reports `unsupported` with the component reference before setup or routing. An `escape { off }` declaration cancels that component's request.

Placement normally picks the best of a few candidates by a route-free estimate. `synth export-kicad --place-route-iterate` instead routes each candidate and keeps the one that routes best, judged by the independent checks rather than by either engine's report. It is opt-in (one extra route per candidate) and falls back to the normal choice when there is only one candidate or the engine is unavailable.

```text
synth export-kicad board.synth --out output/board
```

`--autoroute` no longer exists. It used to opt in to the external router; the router is now the only path, and passing it is an error that points here.

#### Setting up the routing engines

**Step 1 — run the setup script.** It needs no root and is safe to re-run:

```text
scripts/setup-routing-engines.sh
```

It downloads the pinned FreeRouting JAR into `tools/freerouting/`, clones KiCadRoutingTools under `~/.local/share/synth/`, layers a virtualenv over an interpreter that can import `pcbnew` so the Python dependencies install without touching your system packages, builds KRT's Rust router, installs the pinned FastRoute binary for your platform into `~/.local/share/synth/fastroute/` (checksum-verified against the release's `SHA256SUMS.txt`), and prints the environment Synth needs. Re-run it whenever you like — it skips whatever is already in place. `--freerouting-only`, `--krt-only` and `--fastroute-only` each install just that engine.

**Step 2 — confirm what you have.**

```text
scripts/setup-routing-engines.sh --check
synth routers
```

`--check` reports what is installed without changing anything, and `synth routers` tells you which engines Synth can actually use, with the reason for each one that it cannot.

**If an engine is missing**, Synth reports `router_unavailable` along with the paths it searched. FreeRouting needs a Java runtime and the JAR; both are found automatically.

`SYNTH_QUALIFY_ROUTER` pins the engine a qualification run records; the run
then reports that engine honestly missing rather than routing with another.

> [!TIP]
> There is one failure that catches almost everyone. The helper that drives FreeRouting imports KiCad's `pcbnew` module, which ships with **KiCad's own Python** — and that is usually _not_ the `python3` first on your `PATH`. When that happens, point the pipeline at the right interpreter:
>
> ```text
> SYNTH_FREEROUTING_PYTHON=/usr/bin/python3.14 synth export-kicad board.synth --out output/board
> ```

This failure is named `python_bindings_missing` and reported as such, rather than surfacing a raw Python traceback that looks like an engine crash.

The four terminal states are distinct, and only one is fabricable:

| State                | Meaning                                                   |
| -------------------- | --------------------------------------------------------- |
| `routed`             | Independently validated, fabrication-profile compliant    |
| `validation_failed`  | Copper was rejected: topology loss, open nets, DRC errors |
| `review_required`    | Copper exists but a required check could not be performed |
| `router_unavailable` | The engine is not installed or failed to start            |

Only `routed` can pass the release gate. The other three leave the board in place for review and return exit status 1; `--force` does not override any of them, for the same reason it does not override a KiCad DRC error. A check that could not be performed is never treated as a clean check.

Every run writes a record next to the board:

| File                       | Contents                                           |
| -------------------------- | -------------------------------------------------- |
| `<name>.routing.json`      | Run record: state, provenance, statistics, verdict and a bounded routed-copper congestion map |
| `<name>.<engine>.log`      | Engine session log                                 |
| `<name>.freerouting.json`  | Engine's own provenance report                     |
| `<name>.freerouting.ses`   | FreeRouting's Specctra session result              |
| `<name>.connectivity.json` | Independent connectivity and topology findings     |
| `<name>.drc.json`          | `kicad-cli pcb drc` result over the routed board   |

The route record's optional `congestion_map` divides the board into cells no
larger than a 64 × 64 grid and reports up to the 4096 most congested occupied
cells by copper layer, with estimated track length, segment count and via
count. `omitted_cells` reports how many occupied cells were left out; through
vias contribute to every copper layer they span. Its `unresolved_nets`
matches the route record's retry recommendations. This map is diagnostic
occupancy evidence; it is not a DRC or signal-integrity verdict.

#### Escape feasibility (before routing)

A fine-pitch package can be unescapable at the chosen process long before a router runs, and the failure arrives as mysterious necked-down vias rather than as an answer. Every run therefore reports the dense packages whose pads cannot be fanned out at the fabrication floor, in the run record's `escape` field and on the terminal:

```text
escape: U2 (Package_QFP:LQFP-48_7x7mm_P0.5mm, 48 pads, 0.500 mm pitch):
  adjacent pins are 0.500 mm apart and the pads leave 0.200 mm between them;
  a fabrication-floor via needs 0.727 mm between centres, so the drill that
  would fit is 0.073 mm; even a minimum track needs 0.254 mm of gap
  fix: route this package on more layers, use via-in-pad if the process
  allows, or choose a coarser-pitch part
```

It is advisory, not a gate: a router can still complete such a board by staggering vias or necking tracks. What it cannot change is the arithmetic, so the finding states it — the pitch the package offers, the via the floor requires, and the drill that would actually fit. (Idea borrowed from [TraceMaker](https://github.com/DingoOz/TraceMaker)'s `escape` command.)

#### Trying every engine at once

Engines disagree on the same board — one completes a net the other cannot, or uses far fewer vias. `--best-of` runs every installed engine, validates each result independently, and keeps the best attempt:

```text
synth export-kicad board.synth --out output/board --best-of
synth route board.synth --best-of
```

The winner is chosen by the independent verdict, never by an engine's own report: validated state first, then fewer blocking findings, fewer vias, and shorter copper. Each attempt gets its own subdirectory, so every result survives for inspection, and an engine that is not installed simply does not win — the run degrades to the engines present rather than failing.

#### Learning from earlier runs

Set `SYNTH_ROUTING_OUTCOMES_DIR` (or pass `log_routing_outcomes` over MCP) and every run appends a record — board hash, engine, state, open nets, vias, copper length, and the retry order it recommends. A later run on the same board reads the best prior attempt back and prints the order that worked best _before_ routing, so a retry starts from where the last one left off:

```text
SYNTH_ROUTING_OUTCOMES_DIR=~/.local/share/synth/outcomes \
  synth export-kicad board.synth --out output/board
```

Unset, nothing is written: logging is opt-in.

#### The fabrication floor follows the board's process

The minimums the gate enforces — trace width, clearance, drill, annular ring — come from the board's `manufacturer` (`jlcpcb`, `pcbway`, `oshpark`) via the same profiles `synth drc` uses, not from a built-in default. A design that declares a finer process as its manufacturer is judged against that process.

The independent check re-reads the routed board and compares it to the baseline: footprint, pad and net topology must be unchanged, each net must be continuous through real copper, and track/via geometry must meet the fabrication floor. A net completed through a filled zone — a ground plane reached by stitching vias — counts as connected; counting only tracks would report every plane-backed net as open however correctly it was routed. Zones are refilled before DRC so clearances are checked against copper that actually exists.

After FreeRouting, two steps add ground vias where the pour alone is not enough. The first rescues a pour piece that no via ties to the rest of the net (a piece holding only SMD pads is cut off). The second gives every outer ground pad a via (only on pours of nets named like ground: `GND`, `AGND`, `DGND`, `PGND`, `SGND`, `GNDA`, `VSS`, with or without a sheet path; power and signal pours are left alone) within 2 mm of its edge, in the same pour piece, at the nearest legal spot and never inside a pad and never inside the disc the release gate reads a pad as (its larger half-dimension), which the gate would report as a via-in-pad: a decoupling capacitor or protection part whose only ground path is a long run of pour has a long return loop. "Within 2 mm" is a straight line, so a narrow neck in the pour can still make the copper path longer. A pad with no legal spot within 2 mm is reported in the router log (`ground pad C4.2 has no via within 2.0 mm and no room for one`) and counted as `ground_unresolved` in the run record; the fix is a layout change.

The delivered board has those same fills saved into it (the router's board, plus KiCad's `filled_polygon` copper and nothing else), so KiCad opens it showing the connectivity the gate validated rather than unrouted plane pads until you press B. The fills are computed by the installed `kicad-cli pcb drc --refill-zones --save-board` and stored in the file until someone refills. Fills already in a board are never trusted: every export discards them and refills all the pour zones, so a stale or half-filled board cannot be delivered. They were verified on KiCad 10.0.4 only. Synth accepts `kicad-cli` 8 and later, and `--save-board` there could not be checked against the KiCad 8 or 9 documentation from this environment, so a version that lacks it takes the failure path below. The stored fills grow the file by about 1.6x against the unfilled routed board (129 KiB against 80 KiB on the buck board with KiCad 10.0.4; it varies with the routing), and Gerber export from the delivered board now finds the pour copper in the file without a refill. A board is filled completely or not at all: if `kicad-cli` cannot fill every zone, the routed board is delivered unfilled and Synth prints a stderr warning. That failure is not recorded in `routing.json` or `release.json`.

To compare two engines by hand, route each and run the same check over both:

```text
synth route board.synth --out-dir /tmp/fr --freerouting-jar tools/freerouting/freerouting-2.6.0.jar
synth route board.synth --out-dir /tmp/krt --router kicad-routing-tools \
  --kicad-routing-tools-repo /tmp/KiCadRoutingTools
kicad-cli pcb drc --output /tmp/fr-drc.rpt /tmp/fr/fr/board.kicad_pcb
kicad-cli pcb drc --output /tmp/krt-drc.rpt /tmp/krt/krt/board.kicad_pcb
```

Compare signal connectivity, KiCad DRC violations, zone-island reports, runtime, via count, minimum clearance, and via-in-pad usage.

#### KiCadRoutingTools comparison router

[KiCadRoutingTools](https://github.com/drandyhaas/KiCadRoutingTools) is an optional external Rust-accelerated A* router with rip-up/reroute, multi-layer routing, plane handling, and connectivity checkers. Synth does not vendor it; install it in a separate checkout and Python environment, then use the adapter in `tools/kicad_routing_tools_route.py`:

```text
scripts/setup-routing-engines.sh            # installs the checkout and its Python

python3 tools/kicad_routing_tools_route.py \
  output/board/board.synth.kicad_pcb \
  output/board/board.kicad_routingtools.kicad_pcb \
  --repo "${KICAD_ROUTING_TOOLS_REPO}" \
  --python /usr/bin/python3.14
```

The same path is available directly from Synth. Select it with `--router kicad-routing-tools`, for example for a design that asks for an escape method or escape layers; it needs its checkout and a dependency-aware Python interpreter, which Synth discovers — from `KICAD_ROUTING_TOOLS_REPO` / `SYNTH_KRT_PYTHON`, then the `~/…/synth/kicad-routing-tools` checkout `scripts/setup-routing-engines.sh` installs, and a `python3` that imports `pcbnew`:

```text
synth export-kicad board.synth --out output/board
```

Select FreeRouting on request:

```text
synth export-kicad board.synth --out output/board --router free-routing
```

Synth runs KRT in conservative production-review mode by default: it uses `--escalation board --strict-sizes`, keeps vias 0.1 mm away from same-net SMD pads and paste openings, and runs KRT's independent connectivity checker. Synth still writes the routed board when routing is incomplete, but returns exit status 1 and labels the result review-only. KRT's own report is written next to the board as `<name>.krt-stats.json`.

Before a route starts, Synth asks KRT's own `krt_capabilities.py --require` for the modules and flags its helper drives. A checkout that exists but is on the wrong branch, is missing a stage, or does not support a flag is reported as `router_unavailable` with the exact gaps named, rather than routing green against an engine that cannot do what the run record claims. This also means the checkout must be a complete KRT install (KRT 0.23.0 or newer), not just a directory containing `py_router/route.py`.

The independent verdict is also written as a compact quality report at `<name>.quality.json`, beside the run record. Its `passed` field is true only when all pads of every net share one copper island, `kicad-cli pcb drc` ran with zero errors and zero unconnected items, topology matches the exported baseline, and no required check was unavailable. The counts alongside it come from the delivered board and KRT's checker, never from the engine's own summary.

Use `--krt-escalation fab` only when the selected fabrication process has been explicitly approved to relax the board's declared rules. Use `--krt-allow-via-in-pad` only when filled-and-capped via-in-pad is part of the fabrication specification. The production gate rejects open connection groups, delivered dimensions below the board floor, and unapproved via-in-pad sites. `--krt-fab-tier standard|advanced|auto` and `--krt-fab-overrides FILE` expose KRT's fabrication capability floor when a manufacturer-specific override is needed. A board that does not declare `requires via_in_pad` is routed with a positive same-net pad clearance, so no via drill lands in an SMD pad on any package. `--krt-via-cost COST` sets the engine's via cost for every attempt; without it the helper prices vias at 1000 first, to keep signals on one layer, and retries at the engine's default. The route report's engine findings record `requested_via_cost`, the `via_cost` of the attempt that produced the board, and `claimed_total_vias`.

On a routed board, each approved via-in-pad site is listed under `routing.fabrication_notes` in `release.json` and printed as a `fabrication note:` line, so the order can carry the filled-and-capped requirement. A board that is not routed gets no such note.

##### Fast diagnosis route (`--krt-fast`)

Dense qualification boards (the class C and class D contributions under issues #40 and #41) pay for several full router passes before a human learns where the congestion is: the helper's 1000-then-default via-cost ladder, an optional perimeter re-fan, and Synth's three further net-order retries after a rejected candidate. `--krt-fast` collapses that to one pass:

```text
synth route board.synth --router kicad-routing-tools \
  --kicad-routing-tools-repo /path/to/KiCadRoutingTools --krt-fast
```

It works on `synth route`, `synth drc` and `synth export-kicad`, and the same flag is available directly to the helper (`python3 tools/kicad_routing_tools_route.py in.kicad_pcb out.kicad_pcb --repo … --fast`). In this mode the helper hands KRT `--quick 2` (its seed-judge level: main pass only, no net rescue, terminal escalation, phase-3 rip-up ladder, plane finalize, cleanup or smoothing, and no #529 A* iteration extension), uses the engine's own via cost (or the one explicitly given by `--krt-via-cost`), does not re-fan perimeter packages, and Synth does not retry in other net orders. The open nets it reports are the diagnosis, not something to hide behind a second pass: dropping the rip-up ladder deliberately leaves a walled net open instead of rescuing it by moving a bystander, which is where most of a dense board's route time went (measured on the class-C SDRAM node: 47 s to 23 s, with 10 rather than 2 open nets).

A fast run is **review material only**. `--quick` explicitly omits the passes that make a board shippable, so Synth marks every fast result `review_required` — never `routed` — even when the checks that did run found nothing blocking, and it does not install the copper over the un-routed baseline. The candidate is still written beside the run record (`<name>.kicadroutingtools.kicad_pcb`) for inspection, and `krt-stats.json` records `"fast": true` and `"quick_level": 2`; the run record's `validation.unavailable_checks` names the passes that were skipped. Route again without `--krt-fast` before manufacturing.

This shortens the route stage only. The deterministic export, schematic auto-layout and the independent DRC still run in full — on the class-D CM4 carrier the reported 30-minute schematic layout is a separate bottleneck, and a fast route does not turn an `experimental` class-C/D package into a qualified one.

#### FastRoute (Java-free FreeRouting)

[FastRoute](https://github.com/parisxmas/fastroute) is a Rust port of FreeRouting speaking the same Specctra DSN→SES contract, so Synth reuses the same export, clean-netlist, import, and independent validation path. It is a separate optional GPLv3 binary — Synth invokes it, never links or vendors it, and the Apache-2.0 core stays unaffected.

`scripts/setup-routing-engines.sh` installs it, so on a machine set up that way no flag is needed:

```text
synth route board.synth --router fastroute
```

To point at a binary you built or installed yourself:

```text
synth route board.synth --router fastroute \
  --fastroute-binary /path/to/fastroute \
  --freerouting-python /usr/bin/python3   # the interpreter that can import pcbnew
```

`SYNTH_FASTROUTE_BIN` replaces the flag. Without either, Synth looks in `$XDG_DATA_HOME/synth/fastroute/`, then a bundled `tools/fastroute/`, then `PATH`. The pass/thread limits are shared with FreeRouting; FastRoute-specific switches come from `SYNTH_FASTROUTE_PARITY`, `SYNTH_FASTROUTE_ENHANCEMENTS=0`, and `SYNTH_FASTROUTE_MULTI_START=N`. Capability discovery checks `fastroute --version`, and both the quality report and the run record name the exact binary revision. `--best-of` considers every installed engine (KiCadRoutingTools, FreeRouting, FastRoute, Oxitrace and Trouting) and keeps the attempt that passes independent validation with the best cost — never the engine's own claim.

#### Oxitrace (Rust FreeRouting port)

[Oxitrace](https://github.com/pleahmacaka/oxitrace) is another Rust port of FreeRouting speaking the same Specctra DSN→SES contract — it accepts FreeRouting's own `-de`/`-do`/`-mp`/`-mt` flags — so Synth reuses the same round trip as FastRoute, with no FastRoute switch ever reaching it. Like FastRoute it is a separate optional GPL-3.0 binary, invoked over files only. It takes the board-edge floor as its `copper_to_edge_clearance_um` setting (Synth forwards its profile floor instead of leaving Oxitrace's 250 µm default), and `SYNTH_OXITRACE_DETERMINISTIC=1` adds its `--deterministic` work-limit routing. Oxitrace publishes no releases yet, so the setup script builds a pinned commit:

```text
synth route board.synth --router oxitrace
synth route board.synth --router oxitrace --oxitrace-binary /path/to/oxt
```

`SYNTH_OXITRACE_BIN` replaces the flag; without either, Synth looks in `$XDG_DATA_HOME/synth/oxitrace/oxt`, then a bundled `tools/oxitrace/oxt`, then `oxt` on `PATH`.

#### Trouting (direct .kicad_pcb, negotiated congestion)

[Trouting](https://github.com/TommyHolt/trouting) (MIT) is a Python autorouter that reads the placed board through KiCad's `pcbnew`, routes all nets at once with a negotiated-congestion portfolio, stitches ground pours, and writes the `.kicad_pcb` back — no Specctra round trip. Synth drives it from an external checkout, like KiCadRoutingTools, handing it the preserved baseline and an `-o` candidate path; the shared wall clock becomes its `--max-minutes` and the thread limit its `--jobs`. Its part-move suggestion search is off by default (`--no-suggest`): Synth owns placement, so the advice has no consumer. `SYNTH_TROUTING_PLANE_COST` and `SYNTH_TROUTING_TRIES` set its portfolio knobs.

```text
synth route board.synth --router trouting
synth route board.synth --router trouting --trouting-repo /path/to/trouting \
  --trouting-python /usr/bin/python3   # must import pcbnew, numpy, scipy, shapely, Pillow
```

`SYNTH_TROUTING_REPO` / `SYNTH_TROUTING_PYTHON` replace the flags; without them Synth looks in `$XDG_DATA_HOME/synth/trouting`. Capability discovery imports `pcbnew` plus Trouting's requirements under the resolved interpreter before reporting the engine available. Trouting cannot pin nets to layers, so a board whose netclasses declare `layers` is refused for it rather than routed without the guarantee. The Specctra engines (FreeRouting, FastRoute) take the pins as `(use_layer …)` on the net's DSN class.

#### pcb-router (agent-driven layout loop, DRC-checked rounds)

[pcb-router](https://github.com/embeddedci-com/pcb-router) (Apache-2.0, alpha/pre-release at v0.1.0a1) is a Python autorouter built around BGA escapes, bus routing and DRC-checked finish rounds, driven by a `route.json` config its own `plan` drafts from the board. Synth drives only that CLI contract from a pinned venv install: `plan` drafts the config, the adapter pins it down (flexible pin groups removed from parts and buses — BGA escapes and bus routing kept, no pin swaps; escapes off via-in-pad unless the policy approves it; `movable_refs` matching nothing and unblock/hotspots off, so no part moves; the board profile's via floor replaces the upstream default), then `run` routes with the shared thread limit as `--jobs`. A candidate whose `assign.json` reports any swap is refused before validation. Expect minutes per board — every round pays for a KiCad DRC — and treat its result as the draft its own report says it is.

```text
synth route board.synth --router pcb-router
synth route board.synth --router pcb-router --pcb-router-binary /path/to/pcb-router \
  --pcb-router-python /usr/bin/python3   # KiCad's Python (must import pcbnew)
```

`SYNTH_PCB_ROUTER_BIN` / `SYNTH_PCB_ROUTER_PYTHON` replace the flags; without them Synth looks in `$XDG_DATA_HOME/synth/pcb-router-venv/bin/`, then `PATH`. `SYNTH_PCB_ROUTER_FINISH_ROUNDS` sets the finish rounds. Like Trouting it refuses a board whose netclasses pin nets to layers.

For the engine comparison — contracts, licences, pinned versions, and measured routing numbers — see [docs/autorouters.md](autorouters.md).

KRT may adapt to fabrication floors and may write project DRC settings; review those changes explicitly rather than treating a zero-unconnected result as automatic production approval.

### Professional review checklist (per sheet)

- Every pin either connected or explicitly no-connect (Synth's pin reconciliation handles this; confirm `kicad-cli sch erc` agrees).
- Power symbols point the right way: `+3V3`/`VDD` arrows up, `GND` triangles down; `PWR_FLAG` only at supply sources.
- Net labels uppercase, ≤ 16 chars, differential pairs suffixed `_P`/`_N` or `+_`/`_-`.
- Title block carries name, revision, and fab target (Synth emits these from the `board` statement automatically).
- Reference/Value fields must not collide with wires or each other (Synth auto-places them; check visually in an exported PDF).

### Schematic quality score

`python3 tools/schematic_quality.py board.kicad_sch` (needs `kicad-cli`) counts what the checklist above asks you to look for. It plots the schematic, takes the text boxes from the plot and the wires from the `.kicad_sch`, and prints: text pairs that overlap, texts with a wire through them, wire crossings, total wire length, how much of the rectangle the group boxes span they cover, and the share of 10 mm cells in the used area that hold a wire or text. `--json` prints the same as JSON.

It is a floor, not a grade. A schematic can score zero on every count and still be badly grouped: it does not measure grouping, alignment, how far a part sits from its pin, or reading order. The numbers for the USB-C dual UART board (absmach/synth#103) are in the pull request that added the tool.

---

## 2. Parts, BOM, and sourcing

### Where part decisions live

- **Registry first.** A part number change is a registry (or `.synth` `value`) edit followed by re-export — never a BOM-file edit.
- **Never edit `bom.csv` or the generated BOM presets.** If a part number must change, the change happens upstream in the source, or it does not happen.
- Synth instances already carry `MPN` and `LCSC` hidden fields (KiCad BOM tooling and the JLCPCB plugin ecosystem read exactly these field names). Do not invent alternative field spellings.

### Component-class selection rules

- **Ceramic capacitors:** derate for applied DC bias (an X7R "10 µF" at 80 % rated bias may deliver a fraction of nominal); check the dielectric temperature spec; respect the package size the design assumed; avoid microphonic dielectrics in audio paths. This is checked automatically when the capacitor carries `dielectric` and `voltage` structured values — see `E-SYNTH-CAP-001` and [`variants-and-bom.md`](variants-and-bom.md).
- **Resistors:** verify power rating against dissipated power with margin; prefer thin-film for low-noise/sensitive analog nodes.
- **Inductors:** non-standard packages are the risk — prefer parts whose footprint already exists in KiCad's libraries; pin down value, rated current, saturation current, and DCR before layout.
- **RF matching:** C0G/NP0 capacitors and high-Q inductors only.
- **ICs:** the schematic `value` must carry the _full_ manufacturer part number; a partial snippet is a sourcing defect. Synth's registry `mpn` field is the authoritative spelling.

### Fab-house BOM formats

JLCPCB / PCBWay / NextPCB expect their own column mappings (Comment, Designator, MPN, LCSC, DNP, …). Generate them from the exported `.kicad_sch` with `kicad-cli sch export bom --preset <fab> --format-preset CSV` (see §5). Treat the fab BOM as a build output: regenerate, don't maintain.

### Schematic documentation source

Design documentation lives in the `.synth` source, not in KiCad:

- `component R7: resistor "r_generic_0603" dnp` marks do-not-populate: the symbol exports `(dnp yes)`, the part is left out of `bom.csv` and `pnp.csv`, and ERC still checks it like any other part.
  The board marks its footprint `dnp` too. When the part's KiCad footprint is not installed and the export synthesizes a body, the footprint type in `(attr ...)` comes from the part file's `[footprint_dimensions] mount` (`smd`, `through_hole` or `unspecified`), or else from the footprint name (`*_THT` libraries, `THT` in the name). Declare `mount` on a part whose name does not say, such as a JST through-hole header.
- `notes "Title" { "line one" … }` renders a titled text block — under the group's outline box when written inside a `group`, else stacked at the sheet's bottom-left.
- Every `group` gets a caption plus an outline box, and every connector gets a `pin: net` legend generated from the netlist.

### Multi-sheet export (`sheet` blocks)

`sheet "Power" { … }` blocks (and `import`ed files, which lower to a sheet named after the file stem) are split boundaries, and so are `group`s: a board whose single-sheet content still fits the page its policy allows exports as one `.kicad_sch`, byte-identical to before — the split is a large-board repair, not a restructuring of small ones. When the content overflows (`schematic { overflow = "hierarchy" }` asks at the requested page; the default `grow` climbs to A0) and there are two or more boundaries, the export becomes a hierarchy:

- one `<board>_<sheet>.kicad_sch` per boundary, plus the root `<board>.kicad_sch` carrying the components declared outside any sheet and one sheet instance per sub-sheet; for a grouped board the first group merges onto the root, so the root is never an empty page of sheet symbols;
- the root page is the smallest standard sheet that holds what it draws (the merged content plus the wrapped sheet-symbol rows); a requested `schematic { paper }` is a floor, not a cap, and past A0 the root grows taller than A0 on a custom page;
- cross-sheet **signal** nets join through hierarchical labels on sub-sheets and same-named global labels on the root (one per sheet pin and per root endpoint); cross-sheet **power** nets need no labels at all — power symbols connect globally by value;
- a dragged component's sidecar override records the sheet it was placed on, so moving it to another sheet invalidates the stale (sheet-local) coordinates instead of misplacing it.

Verify with `kicad-cli sch erc <board>.kicad_sch` on the root: the whole hierarchy resolves from there.

---

## 3. Symbols and footprints

Synth already prefers KiCad stock symbols/footprints via the registry's `kicad_symbol` / `kicad_footprint` fields (e.g. `Device:R`, `Regulator_Linear:AMS1117-3.3`). Author new library entries only when stock does not cover the part:

- **Reuse check first** — the stock library almost certainly has the 0603 resistor, the SOIC-8, the SOT-23. Do not synthesize what already exists.
- **Symbols:** keep inputs left, outputs right, grounds bottom, power top; merge duplicated pins into proper pin groups; use real electrical pin types (`power_in`, `passive`, …) — wrong types flood ERC with false positives that train everyone to ignore ERC. Validate against the KLC standard (<https://gitlab.com/kicad/libraries/klc>); `kicad-library-tools` can generate and lint. Ground-truth the pin table against the datasheet (or easyeda2kicad by LCSC number) and have a human review the pin table before trusting the part.
- **Footprints:** prefer the generators in `kicad-library-tools` (QFN/LGA/etc. YAML-driven); describe a datasheet land pattern in words before encoding it; always request the 3D model. Flag non-standard pad shapes and missing generator categories for human review rather than improvising.
- **Symbol-integrity gate:** after any registry symbol change, re-export and diff — pin numbers and names must be identical to the previous export. Synth's deterministic UUIDs make this diff mechanical.
- **3D model coverage:** `synth registry qualify` reports, per part, whether the footprint's 3D model resolves (`E-SYNTH-QUAL-016`, review level, never blocking: a model is not needed to fabricate a board). It names a model file that is not installed (a footprint that lists several models passes if any one is installed), a footprint that declares no model, a footprint that is not in KiCad's library, and a part with no KiCad footprint. Expect the mechanical parts (mounting hole, test point, fiducial) to show "no model". A model file missing for a stock footprint usually means `kicad-packages3d` is older than `kicad-footprints`: update both to the same version before treating it as a gap in the registry. A model file (`.step`, `.stp` or `.wrl`, any case) committed under any `qualification/**/models/` (or `step-models/`) directory of the repo also counts, matched by file name (the declared model's, or the default `<name>.step`); `SYNTH_STEP_MODEL_DIRS` (colon-separated directories) adds more places to look, and only those extensions count there too. Two limits: matching is by file name only, so a same-named file in any `step-models/` directory satisfies the check for any part; and the exported `.kicad_pcb` still points KiCad at the system 3D library, so a committed model is used by a render only after the board's 3D export step (for example its `step_export.sh`) maps it in. The repository root is the nearest ancestor of the working directory holding `qualification/` or `.git`; run from outside the repo, only the system library and `SYNTH_STEP_MODEL_DIRS` are searched.

---

## 4. PCB review

- **DRC is a gate, not a suggestion:** `kicad-cli pcb drc --format
report --severity-error --severity-warning --refill-zones
--schematic-parity --exit-code-violations board.kicad_pcb` must be
  clean before handoff. `--schematic-parity` catches drift between
  the schematic and the board — with Synth both come from one IR, so
  any parity error is a bug worth escalating. Count `net_conflict`
  records with `Pad missing net given by schematic (unconnected-…)`
  separately: KiCad names every unconnected pin in the netlist while
  the PCB pad has no net, and those are not cross-net conflicts. Name,
  field and BOM-flag conflicts must be zero.
- **Placement doctrine** (already partially encoded in Synth's
  thematic clusters — `IcBlock`, `LdoBlock`, `Crystal`): decoupling
  capacitors belong at the IC pins, oriented to minimize ground loop
  area and trace inductance; horizontal connectors live near board
  edges; keep packages aligned. Optimize placement for _engineer
  modifiability_, not a one-shot perfect floorplan.
- **Review by rendering, not by imagination:** export board-layer
  SVGs/PNGs (`kicad-cli pcb export svg`, `pcb render`) and actually
  look; render specific regions to check 3D-model interference.
- **Board outline:** declare `outline <width> x <height>` when the
  enclosure fixes the board size, and state why on the statement
  (`reason "fits the enclosure"`); Edge.Cuts is then exactly that
  rectangle and the placer does not fit or tighten it. A non-rectangular
  board is the same statement in a shaped form — `outline circle
  <diameter>`, `outline rounded_rect <w> x <h> radius <r>`, or
  `outline polygon (<x>, <y>) ...` for any closed shape — and
  placement containment, DRC and the exporter all judge parts against
  the shape, not its bounding box. `synth_set_board_shape` (MCP)
  declares or replaces any of these forms; do not hand-write a polygon
  into the placement sidecar instead, because the placer cannot see a
  sidecar outline the exporter draws. A guessed
  outline leaves dead board and triggers `W-SYNTH-BOARD-004`. Without
  the statement the exporter fits the edge round the parts and
  `synth validate` reports the estimated size as an info diagnostic.
  Keep `priority: hard`
  for physical and electrical proximity — a connector edge, a mounting
  hole, or a part that must sit at a pin (decoupling, a regulator's
  switch loop, a crystal, ESD at its connector, series terminations).
  An `edge` or `region` hint on any other part fixes a board span and
  triggers `W-SYNTH-BOARD-005`; make it soft unless an enclosure or
  mating constraint fixes it. Double-sided assembly is an explicit
  engineer decision, never a default.

### Placement JSON coordinate contract

The placement payload that leaves Synth — the MCP `synth_place_with_hints` `component_placements` field and the CLI `synth place` document — is in **footprint-origin coordinates**. Each component's `center` is the point KiCad writes as the footprint's `(at x y)`: the physical origin of the footprint on the board, in nanometres. An overlay of the JSON on the exported `.kicad_pcb` therefore needs no correction.

This is deliberately **not** the same as the internal `synth_place::ComponentPlacement::center`, which is the courtyard-bbox centre the placer, DRC and router reason about. The two differ by the footprint's courtyard offset for asymmetric footprints (USB receptacles, DIP headers):

```
published_center = courtyard_center - rot(courtyard_offset)
```

Serialize internal placements only through `synth_place::to_external`; the KiCad exporter and `to_external` both derive `(at x y)` from the shared `synth_place::footprint_origin` helper, so the board and the published placement cannot drift apart. Emitting the internal courtyard centre here shifts every downstream consumer — notably the synth-ee placement visualisation — relative to the exported board.

The persisted `<design>.placement.layout.toml` sidecar is written in the same space: board millimetres at each footprint's origin, the `(at x y)` the exported board and `component_placements` report. A position copied from a run's output pins the part exactly there, so a sidecar pinned from the last run reproduces it. (It used to be read as the courtyard centre, which moved every part whose origin is off-centre — a connector whose origin sits on a pin — by its courtyard offset on each re-pin, so a fully pinned board never reached a fixed point.) A `relative_to` entry's `dx`/`dy` likewise run between footprint origins.

Run the automatic placer first and read the outline it produces; use a
placement sidecar only to fix specific parts. A sidecar entry gives that part
its starting slot: the placer keeps the entry's rotation and the order of the
pinned parts, then slides them toward the board edge to close bands no
courtyard uses, so the finished board is no larger than the floorplan the pins
describe. `priority = "hard"` entries win over soft ones; a fully pinned
floorplan skips the automatic search but still gets the band pass. A floorplan
that uses a `relative_to` entry keeps its pinned coordinates exactly, because
the band pass moves one part at a time. A board that declares `outline` is the
exception: the rectangle is fixed, so the band pass, the pinned-outline
widening and the final fit all stand down and the sidecar coordinates stay as
written.

### Silkscreen reference labels

The export keeps each part's reference label on the board and clear of other parts and labels: it tries the long-standing offset first, then the other three sides of the part, and keeps the offset if nothing fits. Two optional schemas steer it.

A part file can state a preference in its `[footprint_dimensions]` table:

```toml
[footprint_dimensions]
width_mm = 3.54
height_mm = 8.62
label_side = "below"   # above | below | left | right, tried first
label_hidden = true    # leave the label off the silkscreen
```

A design can override one label in `<design>.placement.layout.toml`, keyed by designator (this file is board millimetres, and so are these offsets):

```toml
[labels.R9]
dx = 0.0          # label centre relative to the part's courtyard centre,
dy = -3.0         # in board axes
angle = 0         # degrees in board axes, even on a rotated part; 0 reads left to right
priority = "hard" # hard: use it as given, kept on the board; soft (default): try it first

[labels.C3]
hide = true       # hide it; `hide = false` shows a part file's hidden label
```

A hidden label takes no room. A sidecar entry beats the part file, and a hard offset is not checked for collisions but is pulled back inside the board edge. `angle` and `priority` apply to an offset: without `dx` or `dy` they do nothing, and if only one of the two is given the other counts as 0. A designator that names no part is ignored. A sidecar that does not parse is ignored as a whole, so a typo in one entry (for example `priority = "firm"`) drops every label entry and every part position in that file. The sidecar schema version is unchanged: the `labels` table is optional, and an older file without it loads as before.

### Fine-pitch return-via advisory (opt-in)

`--fine-pitch-return-via-advisory` (env `SYNTH_FINE_PITCH_RETURN_VIA_ADVISORY=1`,
MCP `fine_pitch_return_via_advisory`) lists a missing return via beside a
fine-pitch pad row with the breakout wording. Default off. Every missing return
via is an advisory, so the option selects the wording only and does not change
the verdict.

---

## 5. Fabrication exports

Standard export chain (adapt per fab; keep it scripted in the project's `build.sh`):

```bash
kicad-cli version
kicad-cli sch erc --output build/board-erc.rpt \
  --format report --units mm \
  --severity-warning --severity-error --exit-code-violations board.kicad_sch
kicad-cli pcb drc --output build/board-drc.rpt \
  --format report --units mm --refill-zones --schematic-parity \
  --severity-warning --severity-error --exit-code-violations board.kicad_pcb
kicad-cli sch export pdf --output build/schematic.pdf board.kicad_sch
kicad-cli sch export bom --preset JLCPCB --format-preset CSV \
  --output build/bom_JLCPCB.csv board.kicad_sch
kicad-cli sch export netlist --format kicadxml \
  --output build/netlist.xml board.kicad_sch
kicad-cli pcb export gerbers --output build/gerbers/ board.kicad_pcb
kicad-cli pcb export drill  --output build/gerbers/ board.kicad_pcb
```

- **Position files:** JLCPCB and NextPCB want a 5-column CSV (Designator, Mid X, Mid Y, Layer `T|B`, Rotation). KiCad's native `.pos` output doesn't match; convert it.
- **Everything lands in `build/`.** Versioned outputs, never overwriting sources.
- BOM presets per fab are configuration, checked into the project — regenerate from them, never hand-patch the CSVs.

---

## 6. Gerber review

Generate Gerbers for _review_ into a scratch directory if they don't already exist, then render and **look** at them:

```bash
uv pip install pygerber
pygerber gerber convert png build/gerbers/F_Cu.gbr -o f_cu.png -d 600
```

Check for: unexpected shorts between nets, vias intersecting traces or pads, annular-ring violations, silkscreen over pads, and overall fabricability. A DRC pass is necessary but not sufficient — the render is where silly layer-stack mistakes become visible.

---

## 7. Panelization (KiKit)

- Verify `kikit --version` before starting.
- Inspect the source board for edge hazards first: castellations, edge connectors, antennas, plated edges, components overhanging `Edge.Cuts`.
- Resolve grid size, routing gap, tabs, frame, and the fab's panel limits _before_ generating; position tooling holes and fiducials relative to the panel outline.
- Emit strict JSON presets; generate versioned panels into a `build/` subdirectory without touching the source board; render and inspect the panel before reporting done.

Sensible starting values: 2 mm routing gap · 3 mm tabs · 0.5 mm mouse-bite drill at 0.8 mm spacing · 5 mm full frame · 2 mm frame-to-array clearance · no frame break cuts.

---

## 8. Product renders (Blender)

For realistic product imagery from a KiCad project:

1. Regenerate the STEP/GLB for "latest" — never trust a stale GLB by filename (`kicad-cli pcb export step|glb --force --no-dnp --subst-models`, including tracks/pads/zones/silkscreen/mask and `--cut-vias-in-body` where supported).
2. **DRC first.** Stop on violations unless the engineer explicitly authorized proceeding, and record that decision in the handoff.
3. Inspect the exported scene (outline, holes, mounting cutouts) before rendering; replace missing vendor models with a stated deterministic fallback.
4. Render hero / near-overhead top / detail / back views with Cycles
- denoising and **inspect the actual PNGs** — a clean exit code is not a render review.
5. Handoff names: output directory, gallery URL, DRC status, missing -model fallbacks, and remaining geometry simplifications.

Material targets that read as real hardware: deep royal-blue LPI soldermask (moderately glossy, low coat roughness), warm translucent FR4 edges, pale metallic-gold ENIG (not orange), subdued silver SAC solder fillets on dry passives, matte nylon connector bodies.

---

## Datasheet evidence gate

Every component needs an explicit datasheet scope record before a board can pass the MCP release gate. Treat every part as required unless it is in an allowed no-MPN generic class and has an explicit exemption reason. Functional parts such as ICs, modules, semiconductors, power and protection devices, sensors, batteries, and chargers always require review. Any registry or per-instance exact MPN also requires review because a manufacturer datasheet can be looked up. Generic passives, connectors, crystals, mounting hardware, and test points without an MPN may be exempted with a reason. That exemption only records that the generic instance has no selected manufacturer part to review; it does not declare the part electrically irrelevant or waive constraints from another component. Cross-component datasheet constraints are not implemented by this evidence gate and are tracked separately. Registry presence, a URL, or a successful download does not count as review.

Use an authoritative manufacturer document, a supplied document, or a supported supplier result. Record the exact MPN and package, source URL, document identity and revision or SHA-256, reviewed sections/pages, extracted facts, the design decisions those facts support, and reviewer. Example MCP call:

```json
{
  "file_path": "board.synth",
  "document_path": "downloads/exact-mpn-rev-c.pdf",
  "record": {
    "refdes": "U1",
    "classification": "required",
    "status": "reviewed",
    "mpn": "EXACT-MPN",
    "package": "QFN-32",
    "source_url": "https://manufacturer.example/datasheet.pdf",
    "document_id": "manufacturer document number",
    "document_revision": "Rev. C",
    "reviewed_pages": [8, 9, 32],
    "reviewed_sections": ["pin description, pp. 8-10", "recommended layout, p. 32"],
    "extracted_facts": ["Pin 1 is ...", "Operating supply is ..."],
    "claim_citations": [
      { "fact": "Pin 1 is ...", "page": 8, "quote": "exact text extracted from page 8" },
      { "fact": "Operating supply is ...", "page": 9, "quote": "exact text extracted from page 9" }
    ],
    "reviewed_pin_map": {"VDD": "1", "GND": "2"},
    "design_decisions": ["Verified pin map and supply decoupling against ..."],
    "reviewer": "reviewer name"
  }
}
```

`synth_record_datasheet_evidence` stores this agent-supplied record beside the design in `<design>.synth.datasheet-evidence.json` and binds it to that component's registry snapshot, exact MPN, package, properties and pin definition. It does not bind component reviews to placement, routing, connectivity or layer count; changing those board-level properties does not stale the component review. A separate board-compliance result must be invalidated when the geometry, connectivity, configuration or rules it checked change, but that result is outside this gate. Required parts must be looked up by exact MPN using `synth_get_part_web`/`synth_search_registry_web` or an authoritative manufacturer source. If a registry part has no MPN, supply the exact per-instance MPN in the component declaration (for example `component U1: opamp "lm358_dual" mpn "LM358DR"`) before recording required evidence. Retrieve the actual PDF through the host or supply it locally, then call `synth_inspect_datasheet` for each page that supports the review. This tool returns extracted PDF text to the agent and records the text and page numbers against the PDF hash and one or more source URLs. It uses bounded `pdftotext` from Poppler (`poppler-utils` on Debian/Ubuntu), accepts at most 12 pages per call and 8 MiB of extracted text per PDF, limits PDFs to 32 MiB and extracted text to 256 KiB per page. `document_path` is required for `retrieved` and `reviewed`; Synth computes SHA-256 in bounded memory and copies the document into a project-relative `datasheets/` path. When validating a reviewed record, Synth re-extracts each cited page from the hashed PDF with the same bounded `pdftotext` process and checks each quote against that PDF-derived text. Editing only the inspection ledger cannot add supporting text. Reviewed evidence must cite pages returned by `synth_inspect_datasheet` for the same PDF, and each extracted fact must include a quote from that page. `synth_validate` flags unsupported citations before export. Retrieval alone remains blocked until review fields are recorded. Pin names are compared case-insensitively, with a trailing numeric suffix normalized (`gnd_2` and `GND`), against their package pin numbers; assigning a datasheet label to another pin fails even if all pin numbers are present. The gate reports stable findings for missing classification, retrieval without review, pages not inspected, quotes not in the source, unavailable/changed document, changed component identity, MPN/package mismatch, pin-map conflict, incomplete review, or unavailable source. This checks which source bytes and text support the claims; it cannot prove that an agent understood the text or that an external site is an authoritative manufacturer, so interpretation still requires honest review.

`synth_export`, `synth_build`, and `synth_synthesize` use the same gate. A missing or failing record refuses a release export before creating output files. `allow_incomplete=true` may create an explicitly labelled draft; drafts never receive Gerbers or drill files. Electrical, placement, routing, DRC, and manufacturing gates remain separately visible.

## 9. Handoff gate (all workflows)

Before declaring any Synth-exported design "ready":

- [ ] `synth validate` — zero blocking diagnostics
- [ ] `kicad-cli sch erc` — zero errors, zero warnings
- [ ] `kicad-cli pcb drc` (with `--schematic-parity`) — clean
- [ ] Re-export is byte-identical (determinism intact; no hand-edits lurking in generated files)
- [ ] Every instance carries `MPN`/`LCSC`; `bom.csv` regenerated, not edited
- [ ] MCP `datasheet_evidence` gate passes for the current component identities; required parts have reviewed, exact-MPN/package evidence and exemptions have reasons
- [ ] Visual pass done on the schematic (title block, field collisions, power-symbol orientation) and on Gerber/board renders
- [ ] Liberties taken (value substitutions, footprint substitutions, unreviewed parts) reported explicitly to the engineer

---

## 10. Standards coverage map

Where the published schematic guidelines land in Synth — so a reviewer can check coverage, not folklore. The guidelines below are the ones common to standard schematic design-rule practice, resting on IEEE reference-designator conventions and IPC-2221/IPC-2612-1.

| Guideline                                           | Synth mechanism                                                                                                     |
| --------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| Page size by complexity                             | auto sheet-size selection (`synth-layout`)                                                                          |
| Grid system                                         | 1.27 mm pin grid snap + 2.54 mm placement grid                                                                      |
| Title block                                         | emitted: name, revision, notes, fab target                                                                          |
| Notes on schematic                                  | title-block comments 1–3                                                                                            |
| Standard refdes letters                             | `E-SYNTH-NAME-004` (IEEE table)                                                                                     |
| Refdes uniqueness / letter start                    | `E-SYNTH-NAME-001/002/003`                                                                                          |
| Stock-library symbols, inputs left / power top      | registry `kicad_symbol` + KiCad stock symbols; KLC rules for new parts                                              |
| Polarized-component polarity                        | KG `polarized_cap_miswired` (`E-SYNTH-KG-001`)                                                                      |
| Junction dots                                       | router collects junctions; crossing rules `E-SYNTH-SCHEM-005/006`                                                   |
| Net labels uppercase                                | `E-SYNTH-SCHEM-008`                                                                                                 |
| Short net names (preferably ≤ 4 letters)            | `E-SYNTH-SCHEM-009` — **deliberately 16 chars**: semantic names (`I2C_SCL`) beat brevity for agent-generated sheets |
| Remove open nets                                    | `E-SYNTH-CONNECT-*` + no-connect reconciliation                                                                     |
| Signal flow left→right, power top, ground bottom    | layered placement + power-symbol orientation passes                                                                 |
| Readability of parallel connections                 | `E-SYNTH-SCHEM-002/004/005` + cluster alignment                                                                     |
| Crystal proximity                                   | `Crystal` cluster + `E-SYNTH-SCHEM-003` (decoupling distance)                                                       |
| ERC                                                 | rule-based + value-based + KiCad ERC (§1 gates)                                                                     |
| Netlist verification                                | pin reconciliation + KiCad `--schematic-parity` DRC                                                                 |
| Complete BOM: MPN, package, vendor                  | registry-carried `mpn`/`lcsc_pn`, hidden `MPN`/`LCSC` instance fields, `bom.csv`, supply-chain validation           |
| Decoupling on all ICs                               | `E-SYNTH-POWER-001` (manifest) + KG `ic_decoupling` (undeclared)                                                    |
| Test points + expected voltages (advanced practice) | KG `rail_test_points` — catalog entry until a test-point part exists                                                |

Not yet applicable: revision-history page, table of contents, block diagram sheet. Hierarchical sheets **are** emitted (§P26): a board whose single-sheet content overflows A2 and whose components span two or more `sheet` blocks (or imported files) exports as one `.kicad_sch` per sheet plus a root carrying sheet instances, with cross-sheet signal nets on hierarchical labels. Small boards stay a single sheet.

---

## DFM checks and `--dfm-gate`

`export-kicad` reads the delivered `.kicad_pcb` and records JLCDFM-style
findings in the `dfm` stage of the verification report. The stage lists the
checks it does not make in its `unsupported` field, so a `pass` covers only
what is not listed there.

A Danger finding blocks a release export (`--gerbers` and similar) only when
`--dfm-gate` is passed. Without it the stage is advisory: each finding is
recorded in the report's `findings` list and printed with its rule and board
location, and `release_ready` ignores the stage, including when the board
cannot be read. `--force` does not override a gated block. Only the SMD/hole
rules below are graded for JLCPCB; the PCBWay and OSH Park profiles publish no
silk or pad-spacing figure here, so those rules are not run for them and are
listed in `unsupported`.

Which findings are safe to gate on, against JLCDFM on the CM4 carrier board:

| Rule | Grade here | Authority |
| --- | --- | --- |
| `silk_to_pad` | Danger below 0.15 mm | Same grade as JLCDFM where both report; counts differ (34 vs 22 Danger + 27 Warning), so it can over- or under-report |
| `silk_to_hole` | Danger below 0.15 mm | **Assumed**: JLC does not publish the floor. Do not gate on it alone |
| `silk_line_width` | Warning below 0.15 mm | Advisory; counts are far above JLCDFM's (560 vs 50) |
| `pad_to_pad` | Danger below 0.10 mm, Warning below 0.15 mm | Same order of magnitude as JLCDFM (12 + 50 vs 5 + 40); the 0.07 mm same-net merge tolerance is uncalibrated |
| `pth_to_trace` | Warning below 0.28 mm (pads and vias) on the JLC profiles (pcbway and oshpark use their own 0.2 mm drill-to-copper floor) | Implemented but **known not to match JLCDFM**. Advisory only: it never blocks |
| `tht_to_smd` | Danger below 2.1 mm **pad edge to pad edge** between a through-hole pad and an SMD pad of another part, one finding per pad pair | JLCDFM's THT-to-SMD row measures the pads, not the courtyards; `synth-place` keeps 2.1 mm courtyard to courtyard as a conservative proxy. On the CM4 carrier board this rule and JLCDFM both report 7 Dangers at 1.42–1.98 mm |
| `solder_mask_opening` | Danger below 0.1 mm between two solder-mask openings on the same side | JLCPCB's published 0.1 mm minimum. The opening is the pad grown by the board's `pad_to_mask_clearance` and the pad's `solder_mask_margin`; openings that meet or overlap are one opening |

Until these are calibrated, no rule is authoritative enough to block releases
by default. Silk text and silk curves are counted, not measured; custom and
trapezoid pads are measured by their bounding box (a trapezoid's `rect_delta`
included) and counted. `pth_to_trace` measures through-hole pad drills and via
barrels against tracks, arc tracks included. `tht_to_smd` compares the copper
outlines of through-hole and SMD pads on different parts and reports each pair
under the floor; `solder_mask_opening` measures the mask gap whatever
the nets, because the openings stay apart even where same-net copper merges. A
track
missing its start, mid or end point cannot be measured and is listed under
`unsupported` as `track_read`. A `(drill ... (offset x y))` leaves the hole at the pad and
moves the copper by the offset. A TOML profile that omits the DFM floors runs
none of these rules (they read 0); only the built-in JLC profiles set them.
`--dfm-gate` blocks a release export only: with no `--gerbers` or similar it
is reported but nothing is stopped, and a board it cannot read blocks a gated
release and marks the manifest `release_ready: false`.

`crates/synth-drc/tests/dfm_committed_boards.rs` pins the findings on the
committed RP2350 example and checks that the buck board has no findings
(it passes `--dfm-gate`), so a rule change that moves a count is visible in review.

_See also: [`schematic-procedures.md`](schematic-procedures.md) for the export pipeline internals, [`diagnostics/README.md`](diagnostics/README.md) for `E-SYNTH-*` meanings, and [`protocol-v1.0.md`](protocol-v1.0.md) for the MCP wire format._
