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
machine. `--best-of` runs every eligible installed engine and keeps the attempt that
passes independent validation with the best cost. `synth route --placement`
with no `--router` (a layout author's placement, see docs/layout-pack.md) tries
FastRoute and then FreeRouting, and stops at the first that routes the board.

Install the managed engines with `scripts/setup-routing-engines.sh` (see
`scripts/README.md`), or point Synth at engines you already have with the
flags and environment variables listed below.

**Selection when no router is named.** FastRoute routes every design that
asks for no escape. It honours `requires via_in_pad`, and it has no separate
escape stage, so `escape { off }` asks nothing of it. A component that asks
for an escape `method` or `layers` selects KiCadRoutingTools, the only
engine that follows one. An explicit
`--router` / `router` argument always wins. `synth_build` (MCP) tries the default engine first
and then falls back across the installed engines and the layer ladder,
reporting every attempt; `synth route`/`synth export-kicad`/`synth drc`
and the MCP `synth_route`/`synth_export` tools run the single selected
engine. The first routing command on a fresh install provisions a
missing engine automatically (`SYNTH_NO_AUTO_SETUP=1` disables that).

## Route with Tau (default)

Tau is the default engine: with no `--router` named, a board routes with Tau,
automatic placement routing tries it first, and the `--best-of` portfolio and
the MCP `synth_build` fallback include it. Any other engine is still chosen
with `--router` (MCP `router`). Tau is built from its own checkout and setup
does not install it, so a machine may lack it. Synth builds, routes and passes
`synth routers --setup` without it: FastRoute then routes in its place, and
the routing record names the engine that did.

Build the Tau CLI in a separate checkout and put KiCad 10.0.x's `kicad-cli` on
`PATH`. From Synth with the checkouts side by side, run

```bash
cargo build --release --locked -p synth-cli
(cd ../tau && cargo build --release --locked -p tau-cli)
export SYNTH_TAU_BIN="$(realpath ../tau/target/release/tau)"
target/release/synth routers
target/release/synth route examples/divider/divider.synth --router tau
```

The CLI option `--tau-binary` takes precedence over `SYNTH_TAU_BIN`, then Synth
looks for `tau` on `PATH`. MCP calls can pass `tau_binary`.

Synth hands the exported board to `tau autoroute`. Tau reads widths,
clearances, via sizes and custom rules from the KiCad project beside the
board, routes it, has KiCad pour the copper areas and run its design rule
check, and repairs what the pour left apart. Synth then judges the result
again with its own pipeline, as for every engine.

Synth passes its decisions to Tau as a plan (`<name>.tau.work/plan.json`):
the retry order of the request becomes the nets to lay first, and each
netclass layer pin becomes the layers that net keeps its tracks to. Names
the board no longer has are left out. Unless the design approves via-in-pad,
the plan also bars vias from every surface pad, the large pad under a chip
included.

Where the design approves via-in-pad and the process fills and caps such a
via, the plan gives Tau its size for the pads of each component with
`escape { method underpad }`: the finer drill of the profile and its land.
Tau uses that via only in those pads, which is where the board's own rule
allows it.

When connections stay open, the failure names the open nets and what is in
their way, for example `D+ is blocked by D- on F.Cu at (27.5, 24.9) mm`, or
says that fixed copper, a keepout or the board edge shuts a net in. The
full list with coordinates is in the router report (`<name>.tau.json`,
`stuck`). A caller can change the order, the layer pins or the placement on
that evidence.

The span vias of `--tau-span-vias` go into the plan too: Tau takes a
microvia, blind or buried via for a layer change inside a granted span, and
stacks microvias of one net. With them, an `escape { method underpad }` that
names layers is accepted when a granted span reaches each of those layers.

Two features exist only in Tau's older `route-project` command, so a design
that uses either still takes that path, described in the rest of this
section: a span schedule with `"through": false`, and the measured planar
USB pair.

Synth builds the same rules as `routing-rules`, combines them with the
fabrication profile, and passes the preserved KiCad project to `tau route-project`.
Tau applies the profile's pad spacing to the gap from a via land to a pad,
including on the same net. For profiles with a positive silk-to-hole minimum,
Synth also sends the measured silkscreen strokes and filled outlines from
both faces in board coordinates. Tau checks the gap from the through drill
to the printed graphic. Text and unreadable curves remain outside this check.
The adapter starts at 0.235 mm pitch. If the first search leaves opens
or refill cuts an existing connection, Synth can retry once. The retry
uses 0.228 mm for finer access. On `jlc-hdi` boards and above eight copper layers, a search
that exhausts its work budget retries at 0.25 mm to reduce the number
of grid points. Each attempt starts from the original board, with
the same rules, adaptive routing, optimization and a 0.25 mm hole spacing
floor. Each gets up to 16 repair rounds within the shared pass and time
limits. The session log records both attempts and
`provenance.settings.attempted_pitches_nm` records their order. A filled ground plane
enables repouring. Tau supports even copper counts from 2 through 32
with through vias and one ground net. Beyond eight layers the default
stack distributes dielectrics within a nominal 1.6 mm board. Supply the
actual stackup for fabrication and electrical analysis. The adapter reserves declared power layers and
intersects each netclass layer pin with the remaining signal layers. A
single-layer pin also prohibits vias. An empty intersection, a stack
mismatch or a package escape request stops the route.

For a 4, 6 or 8 layer design using the `jlc-hdi` profile, supply an
explicit drill schedule with `synth route board.synth --router tau
--tau-span-vias spans.json`. This CLI option requires a Tau build
with Synth span support. Omit the option for through holes only.
The schedule below illustrates the JSON format. Dimensions are in
nanometres. Confirm every drill family and span with the fabricator.

```json
{
  "through": true,
  "types": [
    {"kind":"micro", "span":{"from":"F.Cu","to":"In1.Cu","diameter":300000,"drill":100000}},
    {"kind":"blind", "span":{"from":"F.Cu","to":"In2.Cu","diameter":300000,"drill":100000}},
    {"kind":"buried","span":{"from":"In2.Cu","to":"In3.Cu","diameter":400000,"drill":200000}}
  ]
}
```

The example targets six layers. Keep `through` enabled when the export
already contains through ground stitches. Signal tracks still obey
plane exclusions. The adapter applies a conservative 0.10 mm annular
ring across all drill families and checks both faces for ink.
Tau checks the schedule and KiCad project minima before routing, then
reopens the result. Inspect the saved copper for the chosen drills.
A grant allows a transition without requiring it. Span mode skips
automatic return-via repair. Review return warnings and unsupported
stitches on the delivered board. These checks cover geometry and
connectivity only. They do not model lamination, stacking or aspect ratios.

On a multilayer board a single rail with `plane` and an explicit
`layers "F.Cu" "In2.Cu" "B.Cu"` gets In2.Cu, leaving In1.Cu for ground
when there are no package escapes. The outer ground pours stay in place.
A four-layer board with an unpinned rail still uses both inner planes.
Synth labels supply planes as power in the exported copper table. The reversible USB plan is
limited to two layers. Plane coverage describes the refilled geometry and
does not establish impedance or coupling.

The JSON run record identifies the baseline, the delivered board and the
Tau report. The generated policy lives at `provenance.settings.policy`.
The adjacent `routed/` directory holds Tau's original project. Synth can add
ground vias and move labels on a separate copy before validating it, so
compare the engine report with the actual delivered board. The delivered
board's `signal_integrity` findings are authoritative. A partial route,
malformed report, timeout or failed independent check prevents promotion.

## Compile rules for a separate router

Use `synth routing-rules design.synth --registry registry > rules.json` before routing. This command resolves the design without invoking a router. After routing, run `synth drc design.synth --registry registry --board routed.kicad_pcb`. The latter reads the design and finished copper independently. Regenerate the JSON when the design or registry changes.

The `synth.routing-rules.v1` document covers trace widths and return vias. It accompanies the exported board, project constraints and manufacturer rules. Each entry in `nets` is keyed by the exact net name and contains its numeric IR ID, its return role, the declared class trace width and the width derived from a declared class current. Widths are in nm. A null value means no such declaration. The ID lets consumers compare predicted warnings with the `nets` and `witness` fields of the finished-board diagnostics.

For [W-SYNTH-DRC-016](diagnostics/W-SYNTH-DRC-016.md), use the larger of `dielectric_nm` and the widest routed via pad diameter plus `via_clearance_nm`. Apply this window inclusively along each axis. A `medium` net uses at least `medium_nm`. Seek ground vias for `signal` and `medium` nets. A `slow` net is still checked but skips repair. `ground` and `dc_rail` are exempt. The classifier accounts for switching nodes and other evidence of fast edges before exporting the roles.

## The engines

| Engine | `--router` | Pinned version | Licence | Runtime | Contract |
|---|---|---|---|---|---|
| [KiCadRoutingTools](https://github.com/drandyhaas/KiCadRoutingTools) | `kicad-routing-tools` | v0.24.5 | MIT | Python + compiled Rust core, KiCad `pcbnew` | reads/writes `.kicad_pcb` via its helper chain |
| [FreeRouting](https://github.com/freerouting/freerouting) | `freerouting` | 2.6.0 | GPL-3.0 | JVM (Java 25 recommended) | Specctra DSN → SES |
| [FastRoute](https://github.com/parisxmas/fastroute) (default without Tau) | `fastroute` | 0.1.16 | GPL-3.0 | native binary | Specctra DSN → SES |
| [Oxitrace](https://github.com/pleahmacaka/oxitrace) | `oxitrace` | commit `852b64c` (no releases yet) | GPL-3.0-only | native binary (`oxt`) | Specctra DSN → SES |
| [Trouting](https://github.com/TommyHolt/trouting) | `trouting` | v0.4.9 | MIT | Python, KiCad `pcbnew` | reads/writes `.kicad_pcb` directly |
| [Tau](https://github.com/drasko/tau) (default) | `tau` | local build | Apache-2.0 | native binary, KiCad 10.0.x CLI | KiCad project and compiled Synth rules |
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

**FastRoute is Synth's main router and the default** for `export-kicad`,
`route` and `drc`. The others are alternatives, chosen with `--router`.

### KiCadRoutingTools

A Python/Rust A* router with rip-up/reroute, plane handling, BGA/QFN escape
fanout and a fabrication-floor escalation policy. It is the only engine that
follows a requested escape method or layers (`escape { … }`), which makes it
the alternative for escape-heavy boards. Netclass **layer pins** (`netclass { layers … }`) it shares
with the Specctra engines.
Its own knobs (`--krt-escalation`, `--krt-fab-tier`, `--krt-via-cost`,
`--krt-fast`, …) stay in `KiCadRoutingToolsOptions` and never leak into
another engine's command line. Discovery asserts KRT's capability manifest
(`krt_capabilities.py --require`) and that its compiled Rust core imports,
and runs its Python dependency preflight with the configured interpreter.
Thus an incomplete checkout or environment (for example, missing Shapely)
reports `router_unavailable` with the exact gap before an agent spends time
on a route attempt.

### FreeRouting

The reference Specctra autorouter. Mature, deterministic for a given JAR and
input, and the engine most of the qualification corpus was routed with.
Cost: a JVM per run, and the DSN round trip drops board-file facts Synth
carries separately (the copper-to-edge floor is forwarded explicitly since
2.5.0). 2.6.0's release notes report a large jump in clean completions over
2.5.0 on the PCBench corpus (63.5% → 90.0% clean) at roughly double the
total time, because boards that used to stop early now run on until they
are clean.

### FastRoute (default without Tau)

The engine for an ordinary board on a machine without Tau: one managed binary, no checkout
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

## Ground vias added after routing

On a board with an inner ground plane, the post-route repair gives each
surface-mount ground pad a via within 2 mm of its copper. The outer ground pour
already joins those pads, so neither the engine nor the connectivity check sees
that a pad's current must cross the board to reach the plane. Each via goes
where it serves the most pads, a plated ground pin counts as one, and the vias go
only where the routed board has room. The routing report names any pad with no spot for one as an
advisory.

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
| Tau | `--tau-binary` | `SYNTH_TAU_BIN` |
| pcb-router | `--pcb-router-binary`, `--pcb-router-python` | `SYNTH_PCB_ROUTER_BIN`, `SYNTH_PCB_ROUTER_PYTHON`, `SYNTH_PCB_ROUTER_FINISH_ROUNDS` |
