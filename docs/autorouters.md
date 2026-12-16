# Autorouters

Synth does not generate copper itself. It exports an un-routed board, hands
it to an external autorouter, and then judges what came back independently:
connectivity is re-derived from the copper, zones are refilled, and
`kicad-cli pcb drc` runs against the board's fabrication profile. A router's
exit code is never taken as success — FreeRouting-class engines exit `0`
after routing nothing, and every engine here can leave nets open while
reporting a clean run. Whichever engine produced the candidate, the same
validation pipeline decides whether it may be installed over the un-routed
baseline, and the run record (`<name>.routing.json`) names the engine, its
version, and the settings that were applied.

Select an engine with `--router <name>` on `synth route`, `synth drc` and
`synth export-kicad`, with the `router` argument of the MCP `synth_route` /
`synth_export` tools, or with `SYNTH_QUALIFY_ROUTER` for qualification runs.
`synth routers` reports which engines are installed and usable on the
machine. `--best-of` runs every installed engine and keeps the attempt that
passes independent validation with the best cost. `synth route --placement`
with no `--router` (a layout author's placement, see docs/layout-pack.md) tries
FastRoute and then FreeRouting, and stops at the first that routes the board.

Install everything with `scripts/setup-routing-engines.sh` (see
`scripts/README.md`), or point Synth at engines you already have with the
flags and environment variables listed below.

**Selection when no router is named.** FastRoute is the default. Two
design features select KiCadRoutingTools automatically instead, because
it is the only engine that honours them end to end: a declared
`requires via_in_pad`, and any component `escape { … }` intent. An
explicit `--router` / `router` argument always wins over the
recommendation. `synth_build` (MCP) tries the recommended engine first
and then falls back across the installed engines and the layer ladder,
reporting every attempt; `synth route`/`synth export-kicad`/`synth drc`
and the MCP `synth_route`/`synth_export` tools run the single selected
engine. The first routing command on a fresh install provisions a
missing engine automatically (`SYNTH_NO_AUTO_SETUP=1` disables that).

## The engines

| Engine | `--router` | Pinned version | Licence | Runtime | Contract |
|---|---|---|---|---|---|
| [KiCadRoutingTools](https://github.com/drandyhaas/KiCadRoutingTools) | `kicad-routing-tools` | v0.24.5 | MIT | Python + compiled Rust core, KiCad `pcbnew` | reads/writes `.kicad_pcb` via its helper chain |
| [FreeRouting](https://github.com/freerouting/freerouting) | `freerouting` | 2.6.0 | GPL-3.0 | JVM (Java 25 recommended) | Specctra DSN → SES |
| [FastRoute](https://github.com/parisxmas/fastroute) (default) | `fastroute` | 0.1.16 | GPL-3.0 | native binary | Specctra DSN → SES |
| [Oxitrace](https://github.com/pleahmacaka/oxitrace) | `oxitrace` | commit `852b64c` (no releases yet) | GPL-3.0-only | native binary (`oxt`) | Specctra DSN → SES |
| [Trouting](https://github.com/TommyHolt/trouting) | `trouting` | v0.4.9 | MIT | Python, KiCad `pcbnew` | reads/writes `.kicad_pcb` directly |
| [pcb-router](https://github.com/embeddedci-com/pcb-router) | `pcb-router` | v0.1.0a1 (pre-release) | Apache-2.0 | Python (numba kernels), KiCad `pcbnew` | reads/writes `.kicad_pcb` via its `route.json` config |

The workspace also ships its own deterministic router (`internal`), which is
not an external engine: it routes the compiled board inside Synth, is never
the default, and never enters a `--best-of` portfolio.

### Licence policy

Synth is Apache-2.0. GPL-3.0 engines (FreeRouting, FastRoute, Oxitrace) are
integrated only as **separate processes over files**: Synth writes a DSN,
the engine writes an SES, and Synth imports the result. Nothing GPL is
linked, vendored, or copied into this repository, and the setup script keeps
each engine's licence text beside the installed binary or checkout. That is
the same arm's-length pattern the codebase has always used for FreeRouting;
a copyleft engine that could only be consumed by linking or vendoring would
not be integrated. MIT/Apache-2.0 engines (KiCadRoutingTools, Trouting,
pcb-router) are driven the same way, from external checkouts or venvs, for
the same reproducibility reasons — the pinned version is part of the run
record either way.

### KiCadRoutingTools

A Python/Rust A* router with rip-up/reroute, plane handling, BGA/QFN escape
fanout and a fabrication-floor escalation policy. It is the only engine that
honours Synth's escape requests and via-in-pad policy end to end, which is
why a design that declares either (`requires via_in_pad`, an `escape { … }`
block) selects it automatically when no `--router` is named — see the
selection rules below. Netclass **layer pins** (`netclass { layers … }`) it shares
with the Specctra engines.
Its own knobs (`--krt-escalation`, `--krt-fab-tier`, `--krt-via-cost`,
`--krt-fast`, …) stay in `KiCadRoutingToolsOptions` and never leak into
another engine's command line. Discovery asserts KRT's capability manifest
(`krt_capabilities.py --require`) and that its compiled Rust core imports,
so a checkout on the wrong branch reports `router_unavailable` with the
exact gaps instead of routing against a partial engine.

### FreeRouting

The reference Specctra autorouter. Mature, deterministic for a given JAR and
input, and the engine most of the qualification corpus was routed with.
Cost: a JVM per run, and the DSN round trip drops board-file facts Synth
carries separately (the copper-to-edge floor is forwarded explicitly since
2.5.0). 2.6.0's release notes report a large jump in clean completions over
2.5.0 on the PCBench corpus (63.5% → 90.0% clean) at roughly double the
total time, because boards that used to stop early now run on until they
are clean.

### FastRoute (default)

The default engine for an ordinary board: one managed binary, no checkout
or Python environment to provision, and the engine Synth's placement
routing already preferred. A Rust port of the FreeRouting 2.4.x line with bug fixes, differential-pair
and length-matching support, a Java-free binary, and opt-in enhancements
that `--parity` can switch off to reproduce FreeRouting bit for bit. Same
DSN→SES path as FreeRouting, so results are directly comparable;
`SYNTH_FASTROUTE_PARITY`, `SYNTH_FASTROUTE_ENHANCEMENTS=0` and
`SYNTH_FASTROUTE_MULTI_START` control its switches. 0.1.16 adds an opt-in
corner-chamfer setting; Synth does not enable engine switches it cannot
record, so the default run is the upstream default.

### Oxitrace

A newer Rust FreeRouting port. It accepts FreeRouting's own
`-de`/`-do`/`-mp`/`-mt` flags, so Synth drives it through the same helper
and import path as FastRoute — with none of FastRoute's switches. Two
differences are forwarded explicitly: the board-edge floor, as its
`copper_to_edge_clearance_um` setting (its default is 250 µm, below Synth's
300 µm floor), and `--deterministic` when `SYNTH_OXITRACE_DETERMINISTIC=1`
replaces time limits with work limits so a given board routes identically
every time. Oxitrace publishes no GitHub releases or tags yet; the setup
script therefore pins a commit (`852b64c…`) and builds it with Cargo, and
the run record carries the `oxt --version` line plus the pinned commit in
the setup output. Beyond the one-shot CLI it also offers a daemon/MCP/API
surface, which Synth does not use — the file contract is the integration.

### Trouting

A Python router built for dense 2-layer boards with a ground pour: it
routes **all nets at once** (negotiated congestion / PathFinder), predicts
how KiCad will fill zones, and stitches ground pads into the pour with
vias — behaviour no DSN/SES engine has, because the pour never leaves
KiCad's model. It reads net classes and custom rules from the board's own
`.kicad_pro`/`.kicad_dru` and checks its result with KiCad DRC. Synth
hands it the preserved baseline and an `-o` candidate; the shared wall
clock becomes `--max-minutes`, the thread limit becomes `--jobs`, and its
part-move suggestion search stays off (Synth owns placement). Portfolio
knobs are available as `SYNTH_TROUTING_PLANE_COST` and
`SYNTH_TROUTING_TRIES`. Trouting exposes no net-to-layer pin, so it refuses
a board whose netclasses pin nets to layers rather than routing it without
the guarantee.

### pcb-router

An Apache-2.0 (alpha, pre-release) agent-driven layout loop: BGA escapes,
bus routing between BGAs on inner layers, and DRC-checked finish rounds
that route what KiCad still reports unconnected. It is driven by one
`route.json` config that its own `plan` drafts from the board, reads and
writes boards through KiCad's Python, and never writes its input board.
Synth uses only that CLI contract — `plan` to draft, then a pinned config
and `run` — not its MCP server or agent loop.

Two of its headline behaviours are design changes Synth cannot accept, so
the adapter pins both off and then verifies: every flexible pin group is
removed from the drafted config's parts and buses — pin swaps need
schematic/XDC sync, which is outside a routing run — while the BGA
escapes and bus routing those stages exist for are kept, with escapes
forced off via-in-pad unless the fabrication policy approves it. A
non-matching `movable_refs` regex plus `unblock`/`hotspots: false` stop
parts being nudged, and a candidate whose `assign.json` reports any swap
is refused before validation. The upstream-default via is replaced with
the board profile's drill/annular floor. What remains is a conservative
router whose every
round is kept only when KiCad's real unconnected count drops — at the
cost of minutes per board even when small (see the measured table), and
with the engine's own "treat the result as a draft" warning applying in
full. Like Trouting it refuses a board whose netclasses pin nets to
layers rather than routing it without the guarantee.

## Engines considered and not integrated

Two requested engines were evaluated and deliberately **not** integrated:

- **[Tracewright](https://github.com/mayur19/tracewright)** (MIT): licence
  is compatible, but the router itself is not written yet — its README
  reports `tw suite` at 0/1,000 boards routed with the search core stubbed,
  in its own TWB board format rather than KiCad's. There is no engine to
  drive; revisit when the router lands.
- **[KiCad-Autorouter / Copperpath](https://github.com/faisalm7/KiCad-Autorouter)**
  (GPL-3.0): not a standalone autorouter engine. It is a macOS application
  whose primary routing engine is FreeRouting 2.5.0 itself (its setup
  script downloads that JAR), tested only on Apple-silicon macOS with a
  pinned KiCad app bundle, with no release or formal package. Integrating
  it would mean embedding a 1.4 GB application archive to reach the engine
  Synth already runs directly — at a newer pin.

## Differences that matter in practice

- **Layer pins**: KiCadRoutingTools takes netclass `layers` pins as
  `--net-layers`; FreeRouting and FastRoute take them as `(use_layer …)` on
  the net's DSN class, which both obey (on the multirail qualification board,
  a crystal net pinned to F.Cu came back on F.Cu alone from each). Trouting
  and pcb-router refuse a pinned board instead of silently ignoring the pin.
  Every engine's copper is checked against the pins afterwards
  (`E-SYNTH-DRC-023`).
- **Areas that let only some nets in** (`keepout NAME { allow … }`): a DSN
  keepout has no exceptions, so the Specctra engines get no keepout for such
  an area; its rule is checked on the routed copper. FastRoute routes such a
  board in two stages: the allowed nets first with no keepout, then the whole
  board with the area kept out, starting from that wiring.
- **Net-less pads with their own clearance** (fiducials): the DSN drops a
  pad's clearance, so the Specctra engines get a keepout as wide as the larger
  of the clearance and the mask opening.
- **Escapes**: only KiCadRoutingTools honours per-package escape requests.
- **Ground pours**: Trouting routes against the pour (stitching,
  cut-off-island prediction); KiCadRoutingTools plans planes; the
  Specctra engines (FreeRouting, FastRoute, Oxitrace) see zones as plane
  nets in the DSN, and Synth's own island/return-via repair runs after
  them either way.
- **Determinism**: FreeRouting/FastRoute are deterministic per version.
  Oxitrace is deterministic only with `--deterministic`. KiCadRoutingTools
  and Trouting run portfolios whose wall-clock budgets can change which
  attempt wins, so their run records carry the budget that was in force.
- **Speed shape**: the Specctra engines route net-by-net with rip-up and
  are fast on sparse boards, slower as congestion grows. Trouting's
  portfolio parallelises across cores (one setup per job) and earns its
  keep on dense 2-layer boards; KiCadRoutingTools' Rust core is the
  general-purpose middle ground and the only one that escapes dense BGAs.
  pcb-router pays for KiCad DRC after every round, so it runs minutes
  even on small boards — the price of its keep-only-if-better rounds.
- **Failure shape**: every engine can exit `0` with open nets. Synth
  treats that as `validation_failed` (candidate kept for review, baseline
  preserved), never as routed — see the measured outcomes below.

## Measured comparison

Measured 2026-12-09 on the development machine (16 cores, other load
present) with the pinned versions above, routing the same exported board
(`examples/env_logger`, 11 nets) through each engine at Synth's default
limits (40 passes / 4 threads; Trouting and KiCadRoutingTools at their
defaults under the same wall clock) and the same independent validation.
Times are the engine invocation's wall time from the run record (DSN
export/import included for the Specctra engines); the verdict is Synth's,
not the engine's. One board is a smoke comparison, not a ranking — dense
boards are where the engines' designs diverge (see above).

| Engine | Synth verdict | Engine time | Segments | Vias | Wire (mm) | Open nets | Why not `routed` |
|---|---|---|---|---|---|---|---|
| FreeRouting 2.6.0 | routed | 21.1 s | 138 | 28 | 407.6 | 0 | — |
| FastRoute 0.1.16 | routed | 15.7 s | 126 | 10 | 446.5 | 0 | — |
| Oxitrace @852b64c | validation_failed | 8.1 s | 145 | 26 | 372.6 | 0 | 2 clearance violations (0.1091 mm vs 0.1270 mm floor) + F.Cu/B.Cu zones unjoined, per `kicad-cli pcb drc` |
| Trouting 0.4.9 | validation_failed | 35.4 s | 290 | 48 | 349.5 | 0 | 20 vias inside pads (its pour stitching), via-in-pad not approved for this export |
| KiCadRoutingTools v0.24.5 | validation_failed | 30.0 s | 147 | 34 | 388.1 | 0 | 8 blocking findings (incl. vias in pads) |
| pcb-router v0.1.0a1 | validation_failed | 114.5 s (run step; plan step excluded) | 298 | 44 | 419.5 | 0 | 2 vias inside pads (J1), via-in-pad not approved for this export |

Every engine connected every net on this board; the differences are in
cost (time, vias, wire length) and in how much repair the independent gate
still had to do. Note the via counts include Synth's post-route stitching,
so they are not pure engine output. Reproduce with:

```text
for r in free-routing fastroute oxitrace trouting pcb-router kicad-routing-tools; do
  synth export-kicad examples/env_logger/env_logger.synth \
    --out /tmp/bench-$r --router $r --force \
    --allow-unverified-parts --allow-incomplete
done
```

## Selecting and installing

```text
synth routers                                   # what is usable here, and why not
synth route board.synth --router trouting
synth route board.synth --router oxitrace --oxitrace-binary /path/to/oxt
synth export-kicad board.synth --router fastroute --best-of
```

| Engine | Flag | Environment |
|---|---|---|
| FreeRouting | `--freerouting-jar`, `--freerouting-java` | `SYNTH_FREEROUTING_JAR`, `SYNTH_FREEROUTING_JAVA`, `SYNTH_FREEROUTING_PYTHON` |
| FastRoute | `--fastroute-binary` | `SYNTH_FASTROUTE_BIN` |
| Oxitrace | `--oxitrace-binary` | `SYNTH_OXITRACE_BIN`, `SYNTH_OXITRACE_DETERMINISTIC` |
| KiCadRoutingTools | `--kicad-routing-tools-repo`, `--kicad-routing-tools-python` | `KICAD_ROUTING_TOOLS_REPO`, `SYNTH_KRT_PYTHON` |
| Trouting | `--trouting-repo`, `--trouting-python` | `SYNTH_TROUTING_REPO`, `SYNTH_TROUTING_PYTHON`, `SYNTH_TROUTING_PLANE_COST`, `SYNTH_TROUTING_TRIES` |
| pcb-router | `--pcb-router-binary`, `--pcb-router-python` | `SYNTH_PCB_ROUTER_BIN`, `SYNTH_PCB_ROUTER_PYTHON`, `SYNTH_PCB_ROUTER_FINISH_ROUNDS` |
