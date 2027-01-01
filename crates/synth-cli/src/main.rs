// SPDX-License-Identifier: Apache-2.0

#![allow(clippy::too_many_lines)]
#![allow(clippy::too_many_arguments)]

//! `synth` — command-line entry point.
//!
//! Exit codes are part of the agent-facing contract (PRD Chapter 43):
//!
//! - `0` — success
//! - `1` — validation errors (parse, semantic, ERC, ...)
//! - `2` — usage error (bad arguments, file not found)
//! - `3` — internal compiler error (a bug — should never happen)

mod layout_pack;
mod logging;
mod release;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use synth_diagnostics::{NativeCheckEvidence, NativeCheckStatus, UnknownReason};
use tracing::{debug, error, info, warn};

const EXIT_SUCCESS: u8 = 0;
const EXIT_VALIDATION_ERRORS: u8 = 1;
const EXIT_USAGE: u8 = 2;
/// `synth check`: a gate could not be evaluated (verdict `INCOMPLETE`), or
/// `--evidence` no longer matches the design. Distinct from a failed gate.
const EXIT_INCOMPLETE: u8 = 3;
/// `synth check`: there is nothing to evaluate (verdict `EMPTY`).
const EXIT_EMPTY: u8 = 4;

#[derive(Debug, Parser)]
#[command(
    name = "synth",
    version,
    about = "Synth — agent-native EDA compiler",
    long_about = None,
)]
struct Cli {
    /// Worker threads for the parallel compiler stages (the
    /// placer-router repair search). Defaults to the number of
    /// available cores; `RAYON_NUM_THREADS` is honoured when this is
    /// not given. Thread count never changes the generated artifacts,
    /// only how long they take.
    #[arg(long, global = true, value_name = "N")]
    jobs: Option<usize>,

    /// List a missing return via beside a fine-pitch pad row with the breakout
    /// wording. Every missing return via is an advisory, so this selects the
    /// wording only and does not change the verdict.
    /// `SYNTH_FINE_PITCH_RETURN_VIA_ADVISORY=1` (or `true`) also enables it.
    #[arg(long, global = true)]
    fine_pitch_return_via_advisory: bool,

    /// Raise the log level: `-v` is debug, `-vv`/`-vvv` is trace. Default
    /// is info. Diagnostics go to stderr; stdout carries only the
    /// command's own output. `SYNTH_LOG` overrides this when set.
    #[arg(
        long,
        short,
        global = true,
        action = clap::ArgAction::Count,
        conflicts_with = "quiet"
    )]
    verbose: u8,

    /// Log errors only: hide progress and warnings.
    #[arg(long, short, global = true, conflicts_with = "verbose")]
    quiet: bool,

    #[command(subcommand)]
    command: Command,
}

mod agent_assets;

#[derive(Debug, Subcommand)]
enum Command {
    /// Parse, resolve, and lower a SynthSpec file to the IR. Emits
    /// diagnostics from every stage; exits 0 if clean, 1 if any
    /// error-level diagnostic was emitted.
    Validate {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Output format for diagnostics.
        #[arg(long, value_enum, default_value_t = Format::Human)]
        format: Format,

        /// Path to the component registry. Auto-discovered: `--registry`, else `$SYNTH_REGISTRY`, else `./registry/parts` (or an ancestor directory), else the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Path to the Tier-2 (per-user) registry directory.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,

        /// Promote user-part shadowing of shipped parts to a load error.
        #[arg(long)]
        strict_registry: bool,

        /// Skip resolution and lowering; run parsing only.
        #[arg(long)]
        parse_only: bool,

        /// Run the real placer through its bounded ladder and report the board
        /// it gets. Off by default: the cheap checks (the board estimate and
        /// the hard-hint warning) are what the agent loop re-runs.
        #[arg(long)]
        placement_preflight: bool,
    },

    /// Simulate a design against its `<design>.sim.toml` testbench
    /// sidecar. Exits 0 only when every measured limit passes.
    Sim {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Path to the component registry. Auto-discovered: `--registry`, else `$SYNTH_REGISTRY`, else `./registry/parts` (or an ancestor directory), else the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Draft `<design>.sim.toml` from the shapes in the design instead of
        /// running a simulation.
        #[arg(long)]
        suggest: bool,

        /// Overwrite an existing `<design>.sim.toml` when drafting.
        #[arg(long, requires = "suggest")]
        force: bool,

        /// Write the report as one JSON object to stdout.
        #[arg(long, conflicts_with = "suggest")]
        json: bool,

        /// Deadline for the whole `synth sim` run in seconds. Compile time is
        /// not interrupted but counts against the deadline; an expired
        /// deadline returns E-SYNTH-SIM-005 without starting ngspice. The
        /// sidecar's own timeout still applies when it is shorter.
        #[arg(long, value_name = "SECS", conflicts_with = "suggest")]
        timeout: Option<f64>,
    },

    /// Report the design's electrical viability in one place: the netlist
    /// rules, the electrical findings of `validate`, the routed signal and
    /// power integrity rules (with `--board`) and the testbench measures
    /// (with `--simulate`), each with its inputs, limit, margin and
    /// provenance. Missing data is `unknown`, never `pass`. Exits 0 when
    /// every check passes, 1 when one fails or the design does not compile
    /// (state `not_compiled`), and 3 when nothing failed but something is
    /// not known. See docs/electrical-report.md.
    ElectricalReport {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Path to the component registry. Auto-discovered: `--registry`, else `$SYNTH_REGISTRY`, else `./registry/parts` (or an ancestor directory), else the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// The routed `.kicad_pcb` of the design. Runs the routed rules and
        /// reads part positions for the decoupling distance check.
        #[arg(long, value_name = "FILE")]
        board: Option<PathBuf>,

        /// Run the design's `<design>.sim.toml` testbench in ngspice.
        #[arg(long)]
        simulate: bool,

        /// Deadline for the simulation in seconds.
        #[arg(long, value_name = "SECS", requires = "simulate")]
        sim_timeout: Option<f64>,

        /// Write the report as one JSON object to stdout.
        #[arg(long)]
        json: bool,
    },

    /// Parse a SynthSpec file and dump the AST as JSON to stdout.
    /// Diagnostics, if any, are written to stderr.
    DumpAst {
        input: PathBuf,
        #[arg(long)]
        pretty: bool,
    },

    /// Parse + lower a SynthSpec file and dump the canonical IR
    /// (`Board`) as JSON to stdout. Diagnostics go to stderr.
    DumpIr {
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        #[arg(long)]
        pretty: bool,
    },

    /// Compile net widths and return-via rules to JSON for an external router.
    RoutingRules {
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },

    /// Read a routed `.kicad_pcb` and print its copper as the circuit it
    /// adds, as JSON: a node for each pad, each track and via as its
    /// resistance and inductance, each piece of a pour as one node, and the
    /// nets whose copper leaves their pads apart. See docs/copper.md.
    Copper {
        /// Path to the `.kicad_pcb` file.
        board: PathBuf,
        #[arg(long)]
        pretty: bool,
    },

    /// Export a SynthSpec file to a KiCad 8 project directory.
    /// Writes `<name>.kicad_pro`, `<name>.kicad_sch`, `<name>.kicad_sym`,
    /// and `bom.csv` into `--out`. Optional `--gerbers` / `--drill` /
    /// `--step` flags shell out to `kicad-cli pcb export` to generate
    /// manufacturing artifacts alongside the project (Phase 9 slice 3).
    ExportKicad {
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        /// Output directory for the KiCad project. Created if absent.
        #[arg(long = "out", alias = "out-dir", value_name = "DIR")]
        out: PathBuf,
        /// Also emit RS-274X Gerbers via `kicad-cli pcb export gerbers`.
        /// Writes into `<out>/gerbers/`.
        #[arg(long)]
        gerbers: bool,
        /// Also emit Excellon drill files (PTH + NPTH split, with PDF
        /// drill map) via `kicad-cli pcb export drill`. Writes into
        /// `<out>/drill/`.
        #[arg(long)]
        drill: bool,
        /// Also emit a 3D STEP model via `kicad-cli pcb export step`.
        /// Writes `<out>/<name>.step`.
        #[arg(long)]
        step: bool,
        /// Also emit Pick-and-Place (PnP) position file (pnp.csv).
        /// Without this flag no pnp.csv is written.
        #[arg(long)]
        pnp: bool,
        /// Target manufacturer profile name (e.g. jlc, pcbway, oshpark).
        #[arg(long)]
        profile: Option<String>,
        /// Frozen `synth.cost-report.v1` JSON to include in a JLCPCB bundle.
        #[arg(long, value_name = "FILE")]
        cost_report: Option<PathBuf>,
        /// Reviewed placement correction rules in JSON format.
        #[arg(long, value_name = "FILE")]
        corrections: Option<PathBuf>,
        /// Run KiCad schematic ERC (`kicad-cli sch erc`) on the exported schematic.
        #[arg(long)]
        validate_erc: bool,
        /// Write the PCB-side artifacts only (project, DRC rules,
        /// `.kicad_pcb`, BOM, plus PnP with --pnp) and skip the schematic
        /// layout and `.kicad_sch`. Use this when the schematic layout is the
        /// slow stage and the copper is what is needed.
        #[arg(long)]
        pcb_only: bool,
        #[arg(long, value_name = "FILE")]
        verification_report: Option<PathBuf>,
        /// Force export even if Synth ERC validation produces error diagnostics.
        #[arg(long)]
        force: bool,
        /// Repair unresolvable `kicad_footprint` references from the local
        /// KiCad libraries by writing corrected part overlays into the Tier-2
        /// user registry, then re-lower. Without this flag the export reports
        /// the gaps and leaves the registry untouched (refusing unless
        /// `--force` exports a bounding-box fallback).
        #[arg(long)]
        repair_footprints: bool,
        /// With `--repair-footprints`, report each confident correction and
        /// the file it would write without modifying the user registry.
        #[arg(long, requires = "repair_footprints")]
        dry_run: bool,
        /// Least courtyard-to-courtyard gap between any two parts, in mm
        /// (1.0 to 5.0). Overrides `placement { spacing }` in the board file.
        #[arg(long, value_name = "MM", value_parser = parse_spacing_mm)]
        spacing: Option<f64>,
        /// Release mode: refuse to accept any override flag. Suitable for CI
        /// and release gates, where a package that needed an override is not
        /// a package anyone should be able to produce by accident.
        #[arg(
            long,
            conflicts_with_all = ["force", "allow_unverified_parts", "repair_footprints"]
        )]
        safe: bool,
        /// Allow manufacturing-artifact export (--gerbers/--drill/--step)
        /// to proceed even when the board uses a part flagged
        /// `W-SYNTH-PART-UNVERIFIED` (Phase 15, R15.3/§18.8.2). Without
        /// this flag, a fab submission refuses to include unreviewed
        /// parts; the schematic/PCB/BOM files still export normally.
        #[arg(long)]
        allow_unverified_parts: bool,
        /// Path to the Tier-2 (per-user) registry directory.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,
        /// Promote user-part shadowing of shipped parts to a load error.
        #[arg(long)]
        strict_registry: bool,
        /// Deprecated. Every export now routes through the selected
        /// external router; there is no Synth-native route to enable.
        #[arg(long, hide = true)]
        autoroute: bool,
        /// External router that generates the copper. `tau` (default) is a
        /// local CLI; without it `fastroute`, a single managed binary, routes instead. `kicad-routing-tools` needs an installed checkout; `freerouting` uses the
        /// managed JAR, `fastroute` and `oxitrace` the managed Java-free
        /// binaries, and `trouting`/`pcb-router` installed checkouts.
        /// A missing engine is a capability error. See
        /// docs/autorouters.md.
        #[arg(long, value_enum)]
        router: Option<ExternalRouter>,
        /// FreeRouting JAR. Defaults to tools/freerouting/freerouting-2.6.0.jar.
        #[arg(long, value_name = "JAR")]
        freerouting_jar: Option<PathBuf>,
        /// Java executable used for FreeRouting. Defaults to the bundled
        /// tools/jre25/bin/java when present, otherwise `java`.
        #[arg(long, value_name = "JAVA")]
        freerouting_java: Option<PathBuf>,
        /// FastRoute binary (the Java-free FreeRouting port). Defaults to
        /// SYNTH_FASTROUTE_BIN or `fastroute` on PATH.
        #[arg(long, value_name = "BIN")]
        fastroute_binary: Option<PathBuf>,
        /// Oxitrace binary (`oxt`, the Rust FreeRouting port). Defaults to
        /// SYNTH_OXITRACE_BIN or `oxt` on PATH.
        #[arg(long, value_name = "BIN")]
        oxitrace_binary: Option<PathBuf>,
        /// Tau CLI. Defaults to SYNTH_TAU_BIN or `tau` on PATH.
        #[arg(long, value_name = "BIN")]
        tau_binary: Option<PathBuf>,
        /// Trouting checkout, required with `--router trouting`. Defaults to
        /// SYNTH_TROUTING_REPO or the setup script's install location.
        #[arg(long, value_name = "DIR")]
        trouting_repo: Option<PathBuf>,
        /// Python interpreter for Trouting (imports pcbnew plus numpy,
        /// scipy, shapely, Pillow). Defaults to SYNTH_TROUTING_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        trouting_python: Option<PathBuf>,
        /// pcb-router binary. Defaults to SYNTH_PCB_ROUTER_BIN or the setup
        /// script's venv install location.
        #[arg(long, value_name = "BIN")]
        pcb_router_binary: Option<PathBuf>,
        /// KiCad Python for pcb-router's board scripts (must import
        /// pcbnew). Defaults to SYNTH_PCB_ROUTER_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        pcb_router_python: Option<PathBuf>,
        /// KiCadRoutingTools checkout, required with `--router kicad-routing-tools`.
        #[arg(long, value_name = "DIR")]
        kicad_routing_tools_repo: Option<PathBuf>,
        /// Python interpreter containing KiCadRoutingTools dependencies.
        #[arg(long, value_name = "PYTHON")]
        kicad_routing_tools_python: Option<PathBuf>,
        /// KiCadRoutingTools rule-relaxation policy. `board` preserves the
        /// board's declared minimums; `fab` may use the selected fab floor.
        #[arg(long, value_enum, default_value_t = KrtEscalation::Board)]
        krt_escalation: KrtEscalation,
        /// KiCadRoutingTools fabrication capability floor.
        #[arg(long, value_enum, default_value_t = KrtFabTier::Auto)]
        krt_fab_tier: KrtFabTier,
        /// Optional KRT fab-floor override file (`key = value` lines).
        #[arg(long, value_name = "FILE")]
        krt_fab_overrides: Option<PathBuf>,
        /// Minimum same-net pad clearance for KRT vias, in millimetres.
        /// The default keeps vias out of SMD pads and paste openings.
        #[arg(long, default_value_t = 0.1, value_name = "MM")]
        krt_same_net_pad_clearance: f64,
        /// Via cost for KiCadRoutingTools. Absent, the helper tries 1000
        /// first and the engine default on a retry; set, every attempt uses
        /// it. The route report records the requested and the used cost.
        #[arg(long, value_name = "COST")]
        krt_via_cost: Option<u32>,
        /// Permit via-in-pad in the KRT production gate.
        #[arg(long)]
        krt_allow_via_in_pad: bool,
        /// Route fast for diagnosis instead of shipping: one KiCadRoutingTools
        /// pass at `--quick 2`, no via-cost ladder, no perimeter retry and no
        /// net-order retries. Useful for finding congestion on dense (class C
        /// and D) boards before paying for a full route. The result is always
        /// `review_required`, never fabrication-ready.
        #[arg(long)]
        krt_fast: bool,
        /// Try every eligible installed engine and keep the best attempt, judged by
        /// the independent checks rather than by either engine's own report.
        #[arg(long)]
        best_of: bool,
        /// Export a clearly labelled draft even when routing is incomplete,
        /// the router is unavailable, or the board is not fabrication-ready.
        /// The un-routed `<name>.synth.kicad_pcb` is preserved for review or
        /// for an external router to complete. Never fabricate this output.
        #[arg(long)]
        allow_incomplete: bool,
        /// Choose the placement by actually routing each candidate and
        /// keeping the one that routes best, instead of the export path's
        /// route-free estimate. Opt-in: costs one extra route per candidate,
        /// and falls back to the normal choice when routing is unavailable.
        #[arg(long)]
        place_route_iterate: bool,
        /// Wall-clock budget in seconds for `--place-route-iterate`; 0 is the
        /// default of 900. Every routing run is capped at what is left, a share
        /// for the final route is kept back, and the search keeps the best
        /// placement found so far when the budget is spent.
        #[arg(long, default_value_t = 0)]
        place_route_budget_secs: u64,
        /// Let a DFM Danger finding block a release export (`--gerbers` and
        /// similar). Opt-in: the DFM rules are not yet calibrated against
        /// JLCDFM, so by default findings are only recorded.
        #[arg(long)]
        dfm_gate: bool,
    },

    /// Apply the highest-confidence `suggested_fix` from every
    /// diagnostic emitted by `validate` to the source file, in
    /// reverse byte order so earlier patches don't shift later
    /// offsets. Writes the result back to the input file unless
    /// `--dry-run` is set, in which case the proposed new source
    /// is written to stdout.
    Fix {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Path to the component registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Enable SMT quantitative constraint solving during patch application.
        #[arg(long)]
        smt: bool,

        /// Print the patched source to stdout instead of writing
        /// it back to the input file.
        #[arg(long)]
        dry_run: bool,
    },

    /// Emit the JSON Schema (draft-07) for the diagnostic protocol
    /// to stdout. Use this to validate tooling that consumes
    /// `synth validate --format json`.
    Schema {
        /// Schema to emit. Only `diagnostic` is supported in v1.0.
        #[arg(value_enum, default_value_t = SchemaKind::Diagnostic)]
        kind: SchemaKind,
    },

    /// Parse + lower a SynthSpec file, run schematic auto-layout,
    /// and dump the `Layout` (component placements, wires, power
    /// flags, net labels) as JSON to stdout. Useful for debugging
    /// the layouter and for tooling that wants the placement
    /// without going through the KiCad export.
    Layout {
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        #[arg(long)]
        pretty: bool,
        /// Also compute deterministic layout quality metrics
        /// (§7.8.7) and include them as a `score` field in the
        /// output JSON.
        #[arg(long)]
        score: bool,
    },

    /// Parse + lower + run PCB placement (Phase 7). Dumps the
    /// `Placement` IR (board outline + per-component nanometer
    /// coordinates + layer + rotation) as JSON to stdout.
    /// Slice 1A emits a deterministic grid; later slices run the
    /// constraint solver and refinement.
    Place {
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        /// Explicit board width in millimetres. Must be supplied with height.
        #[arg(long)]
        width: Option<f64>,
        /// Explicit board height in millimetres. Must be supplied with width.
        #[arg(long)]
        height: Option<f64>,
        /// Compiler-owned fixed-form-factor board family. Cannot be combined
        /// with explicit width/height.
        #[arg(long)]
        board_family: Option<String>,
        #[arg(long)]
        pretty: bool,
    },

    /// Report which external routers are installed and usable on this
    /// machine, with the reason each is or is not.
    ///
    /// Discovery is read-only and cheap: it locates the FreeRouting JAR and
    /// Java runtime, checks a KiCadRoutingTools checkout for its entry
    /// point, and records the version each would run at. Run this first when
    /// a routing run reports the engine as unavailable — the output names
    /// the exact path that was searched.
    Routers {
        #[arg(long)]
        pretty: bool,
        /// Provision every routing engine into the conventional install
        /// directory (~/.local/share/synth): embedded helper scripts, the
        /// pinned FreeRouting JAR, and pinned checkouts/builds of the
        /// other engines. Idempotent; this is the step that makes routing
        /// work out of the box for a binary installed without a checkout
        /// (prebuilt release, `cargo install`, copied binary). Takes
        /// minutes on a truly fresh machine (clones + one Rust build).
        #[arg(long)]
        setup: bool,
        /// With `--setup`: provision only this engine.
        #[arg(long)]
        engine: Option<String>,
    },

    /// Route a design and dump the routing run record — router identity and
    /// version, settings, input hash, retained artifacts, and the terminal
    /// state — as JSON to stdout.
    ///
    /// The selected external router generates the copper. When no external
    /// engine is installed, this command falls back to the workspace's own
    /// deterministic router and names it as the engine in the run record;
    /// `export-kicad` never falls back, so a fabricable package always carries
    /// copper from a validated external route. The run record is the answer,
    /// and exit code 0 means the board was independently validated rather
    /// than that a router exited successfully. See `synth routers` for what
    /// is installed.
    Route {
        /// Path to a `.synth` source file.
        input: PathBuf,

        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// External router to use. `tau` (default) is a local CLI;
        /// without it `fastroute`, a single managed binary, routes
        /// instead. `kicad-routing-tools` requires an installed checkout;
        /// `freerouting`, `oxitrace`, `trouting` and `pcb-router` are the
        /// alternatives. With `--placement`
        /// and no `--router`, Tau routes first, then FastRoute and FreeRouting
        /// if the preceding engine is unavailable or cannot finish. See docs/autorouters.md.
        #[arg(long, value_enum)]
        router: Option<ExternalRouter>,
        /// FreeRouting JAR. Defaults to tools/freerouting/freerouting-2.6.0.jar.
        #[arg(long, value_name = "JAR")]
        freerouting_jar: Option<PathBuf>,
        /// Java executable used for FreeRouting. Defaults to the bundled
        /// tools/jre25/bin/java when present, otherwise `java`.
        #[arg(long, value_name = "JAVA")]
        freerouting_java: Option<PathBuf>,
        /// FastRoute binary (the Java-free FreeRouting port). Defaults to
        /// SYNTH_FASTROUTE_BIN or `fastroute` on PATH.
        #[arg(long, value_name = "BIN")]
        fastroute_binary: Option<PathBuf>,
        /// Oxitrace binary (`oxt`, the Rust FreeRouting port). Defaults to
        /// SYNTH_OXITRACE_BIN or `oxt` on PATH.
        #[arg(long, value_name = "BIN")]
        oxitrace_binary: Option<PathBuf>,
        /// Tau CLI. Defaults to SYNTH_TAU_BIN or `tau` on PATH.
        #[arg(long, value_name = "BIN")]
        tau_binary: Option<PathBuf>,
        /// Explicit HDI drill schedule (JSON, nanometres). Requires --router tau.
        #[arg(long, value_name = "FILE", conflicts_with_all = ["best_of", "copper_out"])]
        tau_span_vias: Option<PathBuf>,
        /// Trouting checkout, required with `--router trouting`. Defaults to
        /// SYNTH_TROUTING_REPO or the setup script's install location.
        #[arg(long, value_name = "DIR")]
        trouting_repo: Option<PathBuf>,
        /// Python interpreter for Trouting (imports pcbnew plus numpy,
        /// scipy, shapely, Pillow). Defaults to SYNTH_TROUTING_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        trouting_python: Option<PathBuf>,
        /// pcb-router binary. Defaults to SYNTH_PCB_ROUTER_BIN or the setup
        /// script's venv install location.
        #[arg(long, value_name = "BIN")]
        pcb_router_binary: Option<PathBuf>,
        /// KiCad Python for pcb-router's board scripts (must import
        /// pcbnew). Defaults to SYNTH_PCB_ROUTER_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        pcb_router_python: Option<PathBuf>,
        /// KiCadRoutingTools checkout, required with
        /// `--router kicad-routing-tools`.
        #[arg(long, value_name = "DIR")]
        kicad_routing_tools_repo: Option<PathBuf>,
        /// Python interpreter containing KiCadRoutingTools dependencies.
        #[arg(long, value_name = "PYTHON")]
        kicad_routing_tools_python: Option<PathBuf>,
        /// KiCadRoutingTools rule-relaxation policy. `board` preserves the
        /// board's declared minimums; `fab` may use the selected fab floor.
        #[arg(long, value_enum, default_value_t = KrtEscalation::Board)]
        krt_escalation: KrtEscalation,
        /// KiCadRoutingTools fabrication capability floor.
        #[arg(long, value_enum, default_value_t = KrtFabTier::Auto)]
        krt_fab_tier: KrtFabTier,
        /// Optional KRT fab-floor override file (`key = value` lines).
        #[arg(long, value_name = "FILE")]
        krt_fab_overrides: Option<PathBuf>,
        /// Minimum same-net pad clearance for KRT vias, in millimetres.
        #[arg(long, default_value_t = 0.1, value_name = "MM")]
        krt_same_net_pad_clearance: f64,
        /// Via cost for KiCadRoutingTools. Absent, the helper tries 1000
        /// first and the engine default on a retry; set, every attempt uses
        /// it. The route report records the requested and the used cost.
        #[arg(long, value_name = "COST")]
        krt_via_cost: Option<u32>,
        /// Permit via-in-pad in the KRT production gate.
        #[arg(long)]
        krt_allow_via_in_pad: bool,
        /// Route fast for diagnosis instead of shipping: one KiCadRoutingTools
        /// pass at `--quick 2`, no via-cost ladder, no perimeter retry and no
        /// net-order retries. Useful for finding congestion on dense (class C
        /// and D) boards before paying for a full route. The result is always
        /// `review_required`, never fabrication-ready.
        #[arg(long)]
        krt_fast: bool,
        /// Wall-clock budget for the whole external run, in seconds.
        #[arg(long, value_name = "SECS")]
        router_timeout: Option<u64>,
        /// Try every eligible installed engine and keep the best attempt, judged by
        /// the independent checks rather than by either engine's own report.
        #[arg(long)]
        best_of: bool,

        /// Route the parts where this `placement.toml` puts them, inside its
        /// outline, instead of where Synth's placer would: a layout author
        /// (a person or a model) places, the router routes. The file is
        /// checked first, as `synth build-board` checks it.
        #[arg(long, value_name = "FILE")]
        placement: Option<PathBuf>,
        /// Write the routed copper as a `copper.toml`, so the layout author
        /// can fix what the router left and rebuild the same board with
        /// `synth build-board --placement … --copper …`.
        #[arg(long, value_name = "FILE")]
        copper_out: Option<PathBuf>,

        /// Route a preview even when a part has no real footprint. Its pads
        /// are then a guess, and the result is not fabricable.
        #[arg(long)]
        force: bool,

        #[arg(long)]
        pretty: bool,
    },

    /// Read a routed `.kicad_pcb` and check it as an assembly house would:
    /// that each part which only fits one way round shows that way on its
    /// silkscreen, and, given the placement file, that every row puts its
    /// part on its pads, on its side, at its angle. Prints each part and
    /// every finding as JSON, and exits with the validation error code when
    /// there is a finding. See docs/assembly.md.
    Assembly {
        /// Path to the `.kicad_pcb` file.
        board: PathBuf,
        /// The placement (pick-and-place, CPL) file the assembler gets.
        #[arg(long, value_name = "FILE")]
        placement: Option<PathBuf>,
        /// Reviewed placement correction rules in JSON format, as given to
        /// `export-kicad --corrections`.
        #[arg(long, value_name = "FILE")]
        corrections: Option<PathBuf>,
        #[arg(long)]
        pretty: bool,
    },

    /// Route a design and report the independent physical checks: topology
    /// against the baseline the router was given, connectivity re-derived
    /// from copper, and `kicad-cli pcb drc` with zones refilled.
    ///
    /// The selected external router generates the copper; when it is not
    /// installed the run reports `router_unavailable` with no DRC counts.
    /// Dumps the routing run record as JSON to stdout, and exits with the
    /// validation error code unless the board is fabrication-ready.
    Drc {
        /// Path to a `.synth` source file.
        input: PathBuf,

        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// External router to use. `tau` (default) is a local CLI;
        /// without it `fastroute`, a single managed binary, routes
        /// instead. `kicad-routing-tools` requires an installed checkout;
        /// `freerouting`, `oxitrace`, `trouting` and `pcb-router` are the
        /// alternatives. See docs/autorouters.md.
        #[arg(long, value_enum)]
        router: Option<ExternalRouter>,
        /// FreeRouting JAR. Defaults to tools/freerouting/freerouting-2.6.0.jar.
        #[arg(long, value_name = "JAR")]
        freerouting_jar: Option<PathBuf>,
        /// Java executable used for FreeRouting. Defaults to the bundled
        /// tools/jre25/bin/java when present, otherwise `java`.
        #[arg(long, value_name = "JAVA")]
        freerouting_java: Option<PathBuf>,
        /// FastRoute binary (the Java-free FreeRouting port). Defaults to
        /// SYNTH_FASTROUTE_BIN or `fastroute` on PATH.
        #[arg(long, value_name = "BIN")]
        fastroute_binary: Option<PathBuf>,
        /// Oxitrace binary (`oxt`, the Rust FreeRouting port). Defaults to
        /// SYNTH_OXITRACE_BIN or `oxt` on PATH.
        #[arg(long, value_name = "BIN")]
        oxitrace_binary: Option<PathBuf>,
        /// Tau CLI. Defaults to SYNTH_TAU_BIN or `tau` on PATH.
        #[arg(long, value_name = "BIN")]
        tau_binary: Option<PathBuf>,
        /// Trouting checkout, required with `--router trouting`. Defaults to
        /// SYNTH_TROUTING_REPO or the setup script's install location.
        #[arg(long, value_name = "DIR")]
        trouting_repo: Option<PathBuf>,
        /// Python interpreter for Trouting (imports pcbnew plus numpy,
        /// scipy, shapely, Pillow). Defaults to SYNTH_TROUTING_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        trouting_python: Option<PathBuf>,
        /// pcb-router binary. Defaults to SYNTH_PCB_ROUTER_BIN or the setup
        /// script's venv install location.
        #[arg(long, value_name = "BIN")]
        pcb_router_binary: Option<PathBuf>,
        /// KiCad Python for pcb-router's board scripts (must import
        /// pcbnew). Defaults to SYNTH_PCB_ROUTER_PYTHON.
        #[arg(long, value_name = "PYTHON")]
        pcb_router_python: Option<PathBuf>,
        /// KiCadRoutingTools checkout, required with
        /// `--router kicad-routing-tools`.
        #[arg(long, value_name = "DIR")]
        kicad_routing_tools_repo: Option<PathBuf>,
        /// Python interpreter containing KiCadRoutingTools dependencies.
        #[arg(long, value_name = "PYTHON")]
        kicad_routing_tools_python: Option<PathBuf>,
        /// KiCadRoutingTools rule-relaxation policy. `board` preserves the
        /// board's declared minimums; `fab` may use the selected fab floor.
        #[arg(long, value_enum, default_value_t = KrtEscalation::Board)]
        krt_escalation: KrtEscalation,
        /// KiCadRoutingTools fabrication capability floor.
        #[arg(long, value_enum, default_value_t = KrtFabTier::Auto)]
        krt_fab_tier: KrtFabTier,
        /// Optional KRT fab-floor override file (`key = value` lines).
        #[arg(long, value_name = "FILE")]
        krt_fab_overrides: Option<PathBuf>,
        /// Minimum same-net pad clearance for KRT vias, in millimetres.
        #[arg(long, default_value_t = 0.1, value_name = "MM")]
        krt_same_net_pad_clearance: f64,
        /// Via cost for KiCadRoutingTools. Absent, the helper tries 1000
        /// first and the engine default on a retry; set, every attempt uses
        /// it. The route report records the requested and the used cost.
        #[arg(long, value_name = "COST")]
        krt_via_cost: Option<u32>,
        /// Permit via-in-pad in the KRT production gate.
        #[arg(long)]
        krt_allow_via_in_pad: bool,
        /// Route fast for diagnosis instead of shipping: one KiCadRoutingTools
        /// pass at `--quick 2`, no via-cost ladder, no perimeter retry and no
        /// net-order retries. Useful for finding congestion on dense (class C
        /// and D) boards before paying for a full route. The result is always
        /// `review_required`, never fabrication-ready.
        #[arg(long)]
        krt_fast: bool,
        /// Wall-clock budget for the whole external run, in seconds.
        #[arg(long, value_name = "SECS")]
        router_timeout: Option<u64>,
        /// Judge this finished `.kicad_pcb` instead of routing: a board placed
        /// and routed outside Synth (by a model, or by hand in KiCad). It
        /// faces the same checks as a routed board (parts, pads and nets
        /// against Synth's export of the design, footprints unchanged,
        /// connectivity from copper, `kicad-cli pcb drc`, signal integrity)
        /// plus Synth's placement rules read back from the board. No router
        /// runs.
        #[arg(long, value_name = "FILE")]
        board: Option<PathBuf>,

        #[arg(long)]
        pretty: bool,
    },

    /// Write the layout pack for a design: everything a placer and router
    /// outside Synth (a person or a language model) needs to lay the board
    /// out, as LAYOUT.md plus board, parts, placement, nets and rules JSON
    /// with their JSON Schemas. Every "must" in it is a rule
    /// `synth drc INPUT --board BOARD` enforces.
    Brief {
        /// Path to a `.synth` source file.
        input: PathBuf,
        /// The folder to write the pack into.
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },

    /// Print one fact from a design's layout pack as JSON: a part (with the
    /// capacitors bound to it), a net (with its class rules), or a rule (with
    /// its full documentation).
    Facts {
        /// Path to a `.synth` source file.
        input: PathBuf,
        /// `part`, `net` or `rule`.
        #[arg(value_parser = ["part", "net", "rule"])]
        kind: String,
        /// A reference (U1), a net name, or a rule code.
        name: String,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },

    /// Build a KiCad board from a layout written outside Synth: the
    /// design's own footprints at the positions in `placement.toml`, inside
    /// its outline, with the tracks, vias and zones in `copper.toml`.
    ///
    /// Both files are closed and checked first: an unknown field, part, net
    /// or layer, a part left out or placed twice, or a turn that is not a
    /// quarter is refused with a message naming it, and nothing is written
    /// (exit 1). The built board is then judged with
    /// `synth drc INPUT --board OUT`. The formats are in
    /// docs/layout-pack.md and in the pack `synth brief` writes.
    BuildBoard {
        /// Path to a `.synth` source file.
        input: PathBuf,
        /// The part positions and board outline.
        #[arg(long, value_name = "FILE")]
        placement: PathBuf,
        /// The tracks, vias and zones; leave out to build an unrouted board.
        #[arg(long, value_name = "FILE")]
        copper: Option<PathBuf>,
        /// Where to write the `.kicad_pcb`.
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },

    /// Run the deterministic, network-free release/check contract. The
    /// command composes compiler validation, the testbench when one exists,
    /// DRC, and (with --fab) a complete KiCad manufacturing export into one
    /// stable JSON result.
    Check {
        /// Path to a `.synth` source file.
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        /// External router the DRC and manufacturing stages use. Unset, each
        /// stage resolves its own engine; `SYNTH_QUALIFY_ROUTER` still pins
        /// the engine a qualification run records and outranks this flag.
        #[arg(long, value_enum)]
        router: Option<ExternalRouter>,
        /// Run the manufacturing export gate as well as source, simulation and
        /// DRC checks.
        #[arg(long)]
        fab: bool,
        /// Allow manufacturing output containing unverified registry parts.
        #[arg(long)]
        allow_unverified_parts: bool,
        /// Accept a package that carries export overrides, recording why.
        /// Requires --authorized-by. The package stays non-production; this
        /// authorizes the run, it does not clean the package.
        #[arg(long, value_name = "REASON", requires = "authorized_by")]
        override_exception: Option<String>,
        /// Who authorized --override-exception.
        #[arg(long, value_name = "NAME", requires = "override_exception")]
        authorized_by: Option<String>,
        /// Emit machine-readable output. Without this flag a concise summary
        /// is printed while the JSON shape remains available to CI via
        /// `--json`.
        #[arg(long)]
        json: bool,
        /// Refuse to run when this `evidence.json` (written by `synth_export`)
        /// was recorded for a different revision of the design. A stale file
        /// exits 3 and lists the inputs that changed.
        #[arg(long, value_name = "FILE")]
        evidence: Option<PathBuf>,
    },

    /// Report how a design meets its `requirements` block (ADR 0003): every
    /// line met, violated or unverified, and whether the brief is complete.
    /// Exits 1 on blocking parse, lowering or requirements diagnostics, or
    /// when a system requirement is not satisfied.
    Requirements {
        /// Path to a `.synth` source file.
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        /// The exported `.kicad_pcb`: the size line is held to its outline.
        #[arg(long, value_name = "FILE")]
        board: Option<PathBuf>,
        /// Emit the report as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Start the Synth Model Context Protocol (MCP) Server for native AI tool integration.
    Mcp {
        /// Run over stdio (stdin/stdout). Default mode for AI extensions.
        #[arg(long)]
        stdio: bool,

        /// Run over HTTP SSE stream on 127.0.0.1.
        #[arg(long)]
        sse: bool,

        /// Port for HTTP SSE mode.
        #[arg(long, default_value_t = 8081)]
        port: u16,

        /// Path to component registry directory. Auto-discovered (see `synth registry path`).
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
    },

    /// Query real-time distributor stock and pricing for a design's BOM (Phase 9.3).
    SupplyChain {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Path to the component registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Output format for supply status (human table or json).
        #[arg(long, value_enum, default_value_t = Format::Human)]
        format: Format,
    },

    /// Freeze exact per-instance part assignments for a manufacturing variant.
    ProcurementLock {
        /// Path to a `.synth` source file.
        input: PathBuf,
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,
        /// Variant to lock; defaults to the base population.
        #[arg(long)]
        variant: Option<String>,
        /// JSON file to write. Defaults to stdout.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Disposition for one reference designator, e.g. `J1=hand-assembly`
        /// or `H1=mechanical`. Repeat for each part.
        #[arg(long, value_name = "REF=KIND")]
        disposition: Vec<String>,
    },

    /// Calculate a reproducible report from a frozen `synth-cost` input JSON.
    Cost {
        /// JSON file containing a `synth-cost::CostInput`.
        input: PathBuf,
        /// JSON file to write. Defaults to stdout.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },

    /// Compile, place, route, and render 3D PNG (+ optional 2D SVG) of the PCB via `kicad-cli`.
    Render {
        /// Path to a `.synth` source file.
        input: PathBuf,

        /// Output image file path (.png).
        #[arg(long = "out", value_name = "FILE", default_value = "board.png")]
        out: PathBuf,

        /// Render quality (basic or high).
        #[arg(long, value_enum, default_value_t = RenderQuality::Basic)]
        quality: RenderQuality,

        /// Board side to render (top, bottom).
        #[arg(long, default_value = "top")]
        side: String,

        /// Image width in pixels.
        #[arg(long, default_value_t = 2400)]
        width: u32,

        /// Image height in pixels.
        #[arg(long, default_value_t = 1600)]
        height: u32,

        /// Path to the component registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Export 2D top-copper SVG alongside 3D render.
        #[arg(long)]
        svg: bool,
    },

    /// Emit the compiler-owned capability descriptor used by agents and
    /// cloud/UI integrations. This is read-only and never inspects or
    /// mutates a design.
    Capability {
        #[command(subcommand)]
        cmd: CapabilityCommand,
    },

    /// The vetted reference-subcircuit library (`registry/modules/`): list,
    /// inspect, and instantiate modules into a design.
    Module {
        #[command(subcommand)]
        cmd: ModuleCommand,

        /// Module library directory. Defaults to `registry/modules` in the
        /// working directory or an ancestor, else the library this build
        /// ships.
        #[arg(long, value_name = "DIR")]
        modules: Option<PathBuf>,
    },

    /// Inspect the component registry (Phase 15, R15.2): resolve tier
    /// directories, list merged parts, and run a health check.
    Registry {
        #[command(subcommand)]
        cmd: RegistryCommand,

        /// Path to the Tier-1 (shipped) registry. Auto-discovered: `--registry`, else `$SYNTH_REGISTRY`, else `./registry/parts` (or an ancestor directory), else the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Path to the Tier-2 (per-user) registry directory.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,

        /// Promote shadowing (user part overrides shipped) to a load error.
        #[arg(long)]
        strict: bool,
    },

    /// Import component parts into the Tier-2 (per-user) registry (Phase 15, R15.4).
    Part {
        #[command(subcommand)]
        cmd: PartCommand,

        /// Path to the Tier-1 registry `parts` directory. Defaults to the
        /// checkout's `registry/parts`, then the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Path to the Tier-2 (per-user) registry directory.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,
    },

    /// Import an existing KiCad project into Synth source.
    Import {
        #[command(subcommand)]
        cmd: ImportCommand,
    },

    /// Install Synth's design-review and design-build agents and skills.
    Init {
        /// Agent/skill directory family to write.
        #[arg(long, value_enum, default_value_t = agent_assets::Client::Claude)]
        client: agent_assets::Client,
    },

    /// Report whether Synth's installed agent/skill assets match this binary.
    Status {
        /// Check one client instead of both.
        #[arg(long, value_enum)]
        client: Option<agent_assets::Client>,

        /// Emit JSON instead of a table.
        #[arg(long)]
        json: bool,
    },

    /// Remove Synth's installed agent/skill assets.
    Uninstall {
        /// Agent/skill directory family to remove.
        #[arg(long, value_enum, default_value_t = agent_assets::Client::Claude)]
        client: agent_assets::Client,
    },
}

/// Subcommands of `synth module`.
#[derive(Debug, Subcommand)]
enum ModuleCommand {
    /// List the modules, optionally only those matching every word of QUERY.
    List {
        query: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print one module: provenance, ports, parameters and source.
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Add a module to a design: its declaration once, and a `use` block.
    ///
    /// Example: `synth module instantiate ldo_ams1117_3v3 board.synth
    /// --label LDO1 --bind vin=VIN --bind vout=+3V3 --bind gnd=GND`.
    Instantiate {
        id: String,
        /// The design file to rewrite.
        design: PathBuf,
        #[arg(long)]
        label: String,
        /// `port=net`, once per port.
        #[arg(long = "bind", value_name = "PORT=NET")]
        bindings: Vec<String>,
        /// `param=value` override.
        #[arg(long = "param", value_name = "PARAM=VALUE")]
        params: Vec<String>,
        /// `param=reason` for an overridden fixed parameter, or a bare
        /// reason for a deviation of the whole instance.
        #[arg(long = "deviation", value_name = "PARAM=REASON")]
        deviations: Vec<String>,
        /// Print the new design instead of writing it.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Subcommands of `synth capability`.
#[derive(Debug, Subcommand)]
enum CapabilityCommand {
    /// List the actual CLI/compiler surface and supported physical stages.
    List {
        /// Emit a stable JSON descriptor instead of the human table.
        #[arg(long)]
        json: bool,
    },
}

/// Subcommands of `synth registry` (Phase 15, R15.2).
#[derive(Debug, Subcommand)]
enum RegistryCommand {
    /// Print the resolved Tier-1 and Tier-2 registry directories.
    Path,
    /// Materialize the embedded seed registry into the XDG shipped
    /// directory (`$XDG_DATA_HOME/synth/registry/shipped/parts`) so
    /// it is inspectable and every project resolves it without a
    /// checkout. Shipped files are overwritten in place; your own
    /// parts belong in the Tier-2 overlay (`--user-registry` /
    /// `SYNTH_USER_REGISTRY_DIR`).
    Install {
        /// Install into DIR instead of the XDG shipped directory.
        #[arg(long, value_name = "DIR")]
        dir: Option<PathBuf>,
    },
    /// List every merged part id, annotated with its tier.
    List,
    /// Health check: report shadowed parts and unverified parts.
    Doctor,
    /// Search explicit platform roles and interfaces. Always emits a
    /// versioned JSON manifest, including an actionable gap when absent.
    Capabilities {
        #[arg(long)]
        role: Option<String>,
        #[arg(long)]
        family: Option<String>,
        #[arg(long)]
        lanes: Option<u16>,
        #[arg(long)]
        package: Option<String>,
        #[arg(long)]
        pitch_mm: Option<f64>,
        #[arg(long, value_name = "LEVEL")]
        min_evidence: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Qualify every part against its KiCad footprint and symbol:
    /// pin-to-pad coverage both ways, mirrored footprints, package
    /// dimensions, pin classification, and provenance. A check that
    /// cannot run is reported as `unknown`, never as a pass.
    Qualify {
        /// Write the review artifact as JSON to FILE instead of a
        /// human summary on stdout.
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        /// Emit the review artifact as JSON on stdout.
        #[arg(long, conflicts_with = "report")]
        json: bool,
        /// Qualify only this part id.
        #[arg(long, value_name = "ID")]
        part: Option<String>,
        /// Exit 0 even when parts are blocked or unproven.
        #[arg(long)]
        no_fail: bool,
        /// Also ask LCSC what each part's LCSC number sells, and check that it
        /// is the part, in the package its footprint draws. Needs the network;
        /// answers are kept in `~/.synth/lcsc_products` for 30 days.
        #[arg(long)]
        lcsc: bool,
    },
    /// Generate or verify a SHA256 manifest of the Tier-1 registry
    /// (R15.10). The manifest is the deterministic artifact the release
    /// pipeline signs: `synth registry manifest --output manifest.sha256`
    /// then sign that file; CI verifies with `--verify manifest.sha256`.
    Manifest {
        /// Write the manifest to FILE instead of stdout.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,

        /// Verify the tree against a previously generated manifest FILE
        /// instead of generating one.
        #[arg(long, value_name = "FILE", conflicts_with = "output")]
        verify: Option<PathBuf>,
    },
}

/// Subcommands of `synth import`.
#[derive(Debug, Subcommand)]
enum ImportCommand {
    /// Import a KiCad board into a Synth project directory.
    ///
    /// The `.kicad_pcb` is required. Every footprint is matched to a registry
    /// part; a part the registry does not know is generated unverified. The
    /// output directory must be empty or absent: an existing project is never
    /// overwritten.
    ///
    /// Generated parts and the board's own footprints are written outside
    /// `--out`, into the user registry (`--user-registry`, else
    /// `SYNTH_USER_REGISTRY_DIR`), so later imports and exports find them. A
    /// file already there is reused only when it is identical; otherwise the
    /// import writes a numbered one and never rewrites another board's file.
    Kicad {
        /// Path to the `.kicad_pcb` file.
        board: PathBuf,

        /// Optional `.kicad_sch`: adds sheet groups, symbol properties and
        /// no-connects to the source, and is checked against the board.
        #[arg(long, value_name = "FILE")]
        sch: Option<PathBuf>,

        /// Directory to write the Synth project into (empty or absent).
        #[arg(long, short, value_name = "DIR")]
        out: PathBuf,

        /// Path to the Tier-1 registry `parts` directory. Defaults to the
        /// checkout's `registry/parts`, then the embedded seed registry.
        #[arg(long, value_name = "DIR")]
        registry: Option<PathBuf>,

        /// Path to the Tier-2 (per-user) registry directory for generated parts.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,

        /// Print the import report as JSON, the same document the MCP tool
        /// returns.
        #[arg(long)]
        json: bool,
    },
}

/// Subcommands of `synth part` (Phase 15, R15.4).
#[derive(Debug, Subcommand)]
enum PartCommand {
    /// Import a part from LCSC/EasyEDA by its C-prefix product code.
    ///
    /// This is also the correct command for parts found on the
    /// JLCPCB Parts Library (<https://jlcpcb.com/parts>): JLCPCB is
    /// LCSC's sister company and its SMT assembly catalog uses the
    /// exact same C-number ("JLCPCB Part #, formerly also LCSC Part
    /// #" per their own docs) — there's no separate JLCPCB API or
    /// import path, the same `C2040`-style code works here directly.
    ImportLcsc {
        /// LCSC product code, e.g. `C2040`. Also the code shown on a
        /// JLCPCB Parts Library listing (jlcpcb.com/parts) — same
        /// numbering, same part.
        code: String,

        /// Read the EasyEDA CAD JSON from a local file instead of fetching live.
        #[arg(long, value_name = "FILE")]
        from_file: Option<PathBuf>,

        /// Directory to write generated `.kicad_mod` footprints into.
        /// Defaults to `<user_registry>/../footprints`.
        #[arg(long, value_name = "DIR")]
        footprint_dir: Option<PathBuf>,
    },

    /// Import a part from an installed KiCad stock symbol library.
    ///
    /// Reads the physical pin inventory (number, name, electrical type) from
    /// the bundled KiCad symbol via `kicad_lib_loader`, then writes a
    /// `<id>.synth.toml` skeleton into the Tier-2 registry with the pins
    /// pre-filled. Electrical types are carried over from KiCad; capabilities
    /// are left empty for a human/agent to complete from the datasheet.
    ImportKicad {
        /// KiCad `lib_id`, e.g. `Device:R`, `Regulator_Linear:AMS1117-3.3`,
        /// or `MCU_Microchip_SAMD:ATSAMD21E18A`.
        #[arg(default_value = "Device:R")]
        lib_id: String,

        /// Override the generated `PartId` (filename stem). Defaults to the
        /// symbol name (after `:`) lowercased and sanitized.
        #[arg(long, value_name = "ID")]
        id: Option<String>,

        /// Optional `kicad_footprint` reference (e.g. `Resistor_SMD:R_0603`)
        /// to record alongside the symbol.
        #[arg(long, value_name = "LIB_ID")]
        footprint: Option<String>,

        /// Bulk mode (R15.12 seed growth): import every `lib_id` listed in
        /// FILE (one per line; `#` comments and blank lines ignored).
        /// Each result lands unverified in the Tier-2 registry for the
        /// human review queue — see `registry/CREDITS.md`.
        #[arg(long, value_name = "FILE", conflicts_with = "lib_id")]
        batch: Option<PathBuf>,

        /// With `--batch`: stop after N successful imports.
        #[arg(long, value_name = "N", requires = "batch")]
        limit: Option<usize>,
    },

    /// Import a part from a SnapEDA or UltraLibrarian "Export to
    /// KiCad" zip file the user downloaded through their own browser.
    ///
    /// Neither site offers a public API, and both Terms of Service
    /// prohibit automated/scripted access to the site itself — Synth
    /// never contacts snapeda.com or ultralibrarian.com. This reads
    /// only the zip already on disk: it finds the first `.kicad_sym`
    /// and `.kicad_mod` entries, extracts the pin inventory the same
    /// way `import-kicad` does for a bundled stock symbol, copies the
    /// footprint into the Tier-2 registry, and writes a `.synth.toml`
    /// skeleton. Works for any single-part KiCad-format export zip,
    /// not just these two vendors (e.g. KiCad's own "Save symbol as
    /// new library" + "Export footprint" also produce compatible
    /// files).
    ImportZip {
        /// Path to the downloaded `.zip` file.
        zip_path: PathBuf,

        /// Override the generated `PartId` (filename stem). Defaults
        /// to the `.kicad_sym`'s symbol name, lowercased and
        /// sanitized.
        #[arg(long, value_name = "ID")]
        id: Option<String>,
    },

    /// Find a real `.kicad_mod` for parts whose `kicad_footprint` names one
    /// that is not installed.
    ///
    /// A wrong footprint name is the common failure, and the right footprint
    /// is usually already in the local KiCad libraries — so this searches
    /// them by name, reports what it finds, and with `--apply` writes the
    /// correction into the Tier-2 user registry. `synth export-kicad
    /// --repair-footprints` runs the same resolver, so this command is for
    /// inspecting and forcing the repair ahead of an export.
    ///
    /// A match is only applied when it is both confident and clearly ahead
    /// of the runner-up; an ambiguous result is reported, never guessed.
    /// Pin numbers are never touched — see `synth validate`'s
    /// `E-SYNTH-PIN-001` for why that has to stay a human decision.
    ResolveFootprint {
        /// Write the matched footprint into the Tier-2 user registry
        /// instead of only reporting it.
        #[arg(long)]
        apply: bool,

        /// Limit to a single part id. Default: every part in the registry.
        #[arg(value_name = "PART_ID")]
        part_id: Option<String>,
    },

    /// Search parts by keyword: the local registries (Tier-1 + Tier-2,
    /// embedded seed included) and, with `--web`, the JLCPCB/LCSC
    /// catalogue directly plus pcbparts' parametric search.
    ///
    /// Every word of the query must match somewhere in the part's id,
    /// kind, description, MPN or LCSC number, so `synth part search
    /// stm32 f103`, `synth part search C8734` and `synth part search
    /// 32.768 crystal` all work. `--web` adds live stock/price
    /// candidates; a source that cannot be reached is reported on
    /// stderr and the rest still print.
    Search {
        /// Search words (joined with spaces). Omit to list by kind.
        #[arg(value_name = "QUERY")]
        query: Vec<String>,

        /// Only local parts of this kind (aliases work:
        /// `microcontroller`); `--web` candidates are not kind-filtered.
        #[arg(long, value_name = "KIND")]
        kind: Option<String>,

        /// Also search JLCPCB/LCSC and pcbparts live.
        #[arg(long)]
        web: bool,

        /// Maximum results per source (default 20, max 100).
        #[arg(long, value_name = "N", default_value_t = 20)]
        limit: usize,

        /// Emit one JSON document instead of human-readable lines.
        #[arg(long)]
        json: bool,
    },

    /// Write a `<id>.synth.toml` skeleton into the Tier-2 registry
    /// (R15.8 authoring flow, step 1). All pins are emitted with
    /// `required = false` and `electrical_type = "bidirectional"` so the
    /// stub never blocks lowering; fill in the real pinout from the
    /// datasheet, then set `reviewed_by` to clear
    /// `W-SYNTH-PART-UNVERIFIED`.
    Stub {
        /// Part id for the new entry (filename stem).
        id: String,

        /// Pin count for the skeleton (pins are numbered `1..=N`).
        #[arg(long, value_name = "N", default_value_t = 8)]
        pins: usize,

        /// Tier-2 registry directory. Defaults to
        /// `SYNTH_USER_REGISTRY_DIR` / XDG user registry.
        #[arg(long, value_name = "DIR")]
        user_registry: Option<PathBuf>,
    },
}

#[derive(Debug, Copy, Clone, ValueEnum)]
enum Format {
    Human,
    Json,
}

/// The external router an operator selected.
///
/// Tau is the default when available; FastRoute is the fallback. The other
/// engines are explicit choices. There is no Synth-native route: a missing
/// explicitly selected engine is unavailable, not silently replaced.
#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
enum ExternalRouter {
    FreeRouting,
    KicadRoutingTools,
    Fastroute,
    Oxitrace,
    Trouting,
    PcbRouter,
    Tau,
}

impl From<ExternalRouter> for synth_router::RouterEngine {
    fn from(value: ExternalRouter) -> Self {
        match value {
            ExternalRouter::FreeRouting => Self::Freerouting,
            ExternalRouter::KicadRoutingTools => Self::KiCadRoutingTools,
            ExternalRouter::Fastroute => Self::Fastroute,
            ExternalRouter::Oxitrace => Self::Oxitrace,
            ExternalRouter::Trouting => Self::Trouting,
            ExternalRouter::PcbRouter => Self::PcbRouter,
            ExternalRouter::Tau => Self::Tau,
        }
    }
}

/// Whether a validate child's stdout is a complete, clean JSON verdict.
///
/// The child is asked for JSON, so a truncated line (the stage was killed
/// mid-write) or an unparseable one is a failed stage. Treating it as a pass
/// with no diagnostics would let the rest of `check` grade a board it never
/// validated. A `parse_error` the child reports inside otherwise valid JSON is
/// the same failure.
fn validate_stdout_passed(stdout: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(stdout).is_ok_and(|json| {
        !json
            .get("parse_error")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    })
}

/// The engine `SYNTH_QUALIFY_ROUTER` pins, or `selected` when unset.
///
/// A qualification run records the engine its corpus was routed with, so the
/// pin outranks `--router` and the run record always names the engine that
/// produced the copper. A value naming no engine is ignored with a warning
/// rather than quietly routing with something else.
/// Which engines one route runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engines {
    /// The engine named, or the default one.
    One,
    /// Every eligible installed engine; the best attempt wins (`--best-of`).
    BestOf,
    /// These in order; the first that routes the board wins, and the engines
    /// after it do not run.
    FirstRouted(&'static [synth_router::RouterEngine]),
}

impl Engines {
    /// `synth route`'s choice: `--best-of` runs the portfolio, a named
    /// `--router` runs alone, and a layout author's placement with neither is
    /// routed by [`synth_router::PLACEMENT_ENGINES`].
    fn for_route(router: Option<ExternalRouter>, best_of: bool, placement: bool) -> Self {
        match (best_of, router, placement) {
            (true, _, _) => Self::BestOf,
            (false, None, true) => Self::FirstRouted(&synth_router::PLACEMENT_ENGINES),
            _ => Self::One,
        }
    }
}

impl From<bool> for Engines {
    fn from(best_of: bool) -> Self {
        if best_of { Self::BestOf } else { Self::One }
    }
}

/// The CLI spelling of the engine that routes when none is named (see
/// `synth_router::RouterEngine::recommended_for_board`): Tau (FastRoute where
/// Tau is not installed), or KiCadRoutingTools when a component asks for an
/// escape method or layers.
/// Used only when no `--router` was named;
/// an explicit choice always wins.
fn recommended_external(
    board: &synth_ir::Board,
    tools: &synth_router::ToolPaths,
) -> (ExternalRouter, &'static str) {
    let (engine, reason) =
        synth_router::RouterEngine::recommended_for_board_with_tools(board, tools);
    let external = match engine {
        synth_router::RouterEngine::Freerouting => ExternalRouter::FreeRouting,
        synth_router::RouterEngine::KiCadRoutingTools => ExternalRouter::KicadRoutingTools,
        synth_router::RouterEngine::Fastroute => ExternalRouter::Fastroute,
        synth_router::RouterEngine::Oxitrace => ExternalRouter::Oxitrace,
        synth_router::RouterEngine::Trouting => ExternalRouter::Trouting,
        synth_router::RouterEngine::PcbRouter => ExternalRouter::PcbRouter,
        synth_router::RouterEngine::Tau => ExternalRouter::Tau,
        // recommended_for_board never returns these two.
        synth_router::RouterEngine::Internal | synth_router::RouterEngine::Imported => {
            ExternalRouter::Fastroute
        }
    };
    (external, reason)
}

fn pinned_engine(selected: ExternalRouter) -> ExternalRouter {
    let value = std::env::var("SYNTH_QUALIFY_ROUTER")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let Some(value) = value else {
        return selected;
    };
    match synth_router::RouterEngine::parse(&value) {
        Some(synth_router::RouterEngine::Freerouting) => ExternalRouter::FreeRouting,
        Some(synth_router::RouterEngine::KiCadRoutingTools) => ExternalRouter::KicadRoutingTools,
        Some(synth_router::RouterEngine::Fastroute) => ExternalRouter::Fastroute,
        Some(synth_router::RouterEngine::Oxitrace) => ExternalRouter::Oxitrace,
        Some(synth_router::RouterEngine::Trouting) => ExternalRouter::Trouting,
        Some(synth_router::RouterEngine::PcbRouter) => ExternalRouter::PcbRouter,
        Some(synth_router::RouterEngine::Tau) => ExternalRouter::Tau,
        Some(synth_router::RouterEngine::Internal | synth_router::RouterEngine::Imported)
        | None => {
            warn!(
                "SYNTH_QUALIFY_ROUTER={value} names no external router (kicad-routing-tools, \
                 freerouting, fastroute, oxitrace, trouting, tau or pcb-router); the pin is ignored"
            );
            selected
        }
    }
}

impl ExternalRouter {
    fn as_str(self) -> &'static str {
        synth_router::RouterEngine::from(self).as_str()
    }
}

impl From<KrtEscalation> for synth_router::KrtEscalation {
    fn from(value: KrtEscalation) -> Self {
        // One conversion point so the CLI's spelling and the engine's
        // spelling cannot drift into two different meanings.
        match value.as_str() {
            "off" => Self::Off,
            "fab" => Self::Fab,
            _ => Self::Board,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
enum KrtEscalation {
    Off,
    Board,
    Fab,
}

impl KrtEscalation {
    /// The value forwarded to the engine.
    ///
    /// Kept alongside the adapter's own `KrtEscalation` rather than
    /// replaced by it so the CLI surface stays a plain clap enum, and the
    /// two are converted explicitly in one place.
    fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Board => "board",
            Self::Fab => "fab",
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, ValueEnum)]
enum KrtFabTier {
    Standard,
    Advanced,
    Auto,
}

impl KrtFabTier {
    fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Advanced => "advanced",
            Self::Auto => "auto",
        }
    }
}

#[derive(Debug, Copy, Clone, ValueEnum)]
enum RenderQuality {
    Basic,
    High,
}

impl RenderQuality {
    fn as_str(self) -> &'static str {
        match self {
            Self::Basic => "basic",
            Self::High => "high",
        }
    }
}

#[derive(Debug, Copy, Clone, ValueEnum)]
enum SchemaKind {
    Diagnostic,
}

fn main() -> ExitCode {
    // The library alone places with the quick placer; `synth` anneals.
    synth_place::set_anneal_default(true);
    let cli = Cli::parse();
    logging::init(cli.verbose, cli.quiet);
    let fine_pitch_advisory = cli.fine_pitch_return_via_advisory
        || std::env::var("SYNTH_FINE_PITCH_RETURN_VIA_ADVISORY")
            .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let jobs = match cli.jobs {
        Some(0) => {
            // A zero-thread pool is a usage error, not a request for the
            // default: silently running on every core would hide the typo.
            error!("--jobs must be at least 1");
            return ExitCode::from(EXIT_USAGE);
        }
        Some(n) => {
            if let Err(err) = rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .build_global()
            {
                error!("could not configure {n} worker threads: {err}");
                return ExitCode::from(EXIT_USAGE);
            }
            n
        }
        // Default: Rayon's own default, i.e. the available parallelism.
        None => std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get),
    };
    // Size the repair waves identically to the pool so every core gets a
    // distinct candidate instead of queueing (or idling).
    synth_kicad::set_worker_threads(jobs);
    debug!(threads = jobs, "configured worker thread pool");
    let result = match cli.command {
        Command::Validate {
            input,
            format,
            registry,
            user_registry,
            strict_registry,
            parse_only,
            placement_preflight,
        } => validate(
            &input,
            format,
            registry.as_deref(),
            user_registry.as_deref(),
            strict_registry,
            parse_only,
            placement_preflight,
        ),
        Command::Sim {
            input,
            registry,
            suggest,
            force,
            json,
            timeout,
        } => sim(&input, registry.as_deref(), suggest, force, json, timeout),
        Command::ElectricalReport {
            input,
            registry,
            board,
            simulate,
            sim_timeout,
            json,
        } => electrical_report(
            &input,
            registry.as_deref(),
            board.as_deref(),
            simulate,
            sim_timeout,
            json,
        ),
        Command::DumpAst { input, pretty } => dump_ast(&input, pretty),
        Command::DumpIr {
            input,
            registry,
            pretty,
        } => dump_ir(&input, registry.as_deref(), pretty),
        Command::RoutingRules { input, registry } => {
            dump_routing_rules(&input, registry.as_deref())
        }
        Command::Copper { board, pretty } => copper(&board, pretty),
        Command::ExportKicad {
            input,
            registry,
            out,
            gerbers,
            drill,
            step,
            pnp,
            profile,
            cost_report,
            corrections,
            validate_erc,
            pcb_only,
            verification_report,
            force,
            repair_footprints,
            dry_run,
            spacing,
            safe,
            allow_unverified_parts,
            user_registry,
            strict_registry,
            autoroute,
            router,
            freerouting_jar,
            freerouting_java,
            fastroute_binary,
            oxitrace_binary,
            tau_binary,
            trouting_repo,
            trouting_python,
            pcb_router_binary,
            pcb_router_python,
            kicad_routing_tools_repo,
            kicad_routing_tools_python,
            krt_escalation,
            krt_fab_tier,
            krt_fab_overrides,
            krt_same_net_pad_clearance,
            krt_via_cost,
            krt_allow_via_in_pad,
            krt_fast,
            best_of,
            allow_incomplete,
            place_route_iterate,
            place_route_budget_secs,
            dfm_gate,
        } => {
            // Place at the smallest size and route; a board that does not route
            // clean is exported again at the next size, and past the last size
            // without the anneal, so a board is never worse off for it.
            // A board whose parts and edge are all fixed is the same at every
            // size: it is exported and routed once.
            let sizes = if placement_is_fixed(&input, registry.as_deref(), user_registry.as_deref())
            {
                Vec::new()
            } else {
                placement_sizes()
            };
            // One size and seed, run by `export_sizes_at_once`
            // as a process of its own: `tier,seed`, written to the folder the
            // parent names.
            let child: Option<(usize, u64)> = std::env::var("SYNTH_PLACEMENT_TRY")
                .ok()
                .and_then(|spec| {
                    let (tier, seed) = spec.split_once(',')?;
                    Some((tier.parse().ok()?, seed.parse().ok()?))
                })
                .filter(|(tier, _)| *tier < sizes.len());
            let out = match (&child, std::env::var_os("SYNTH_PLACEMENT_TRY_OUT")) {
                (Some(_), Some(dir)) => PathBuf::from(dir),
                // `.` and `..` have no file name, so a folder named after one
                // would be that same folder. A folder yet to be made has none
                // of its own files to lose.
                _ => out.canonicalize().unwrap_or(out),
            };
            // A size run as a process of its own writes its verification
            // report into its own folder: every size writing the one path
            // would leave whichever finished last, kept or not. The parent
            // hands the kept size's report to the path asked for.
            let verification_report = if child.is_some() {
                verification_report.map(|_| out.join(TRY_VERIFICATION_REPORT))
            } else {
                verification_report
            };
            let (sizes, seed_base) = match child {
                Some((tier, seed)) => (vec![sizes[tier]], seed),
                None => (sizes, 0),
            };
            let stem = export_stem_for(&input).unwrap_or_else(|| {
                input
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("board")
                    .to_owned()
            });
            let report = out.join(format!("{stem}.routing.json"));
            // A size is judged by its routing report, not the exit code: a
            // design with an advisory error (an obsolete part) exits non-zero
            // on a board that routed clean.
            let routed_clean = || {
                std::fs::read_to_string(&report)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .is_some_and(|json| json["state"] == "routed")
            };
            // How many things the independent check found wrong with the
            // routed board: DRC errors and open connections. `None` when it
            // was never checked.
            let problems = || -> Option<u64> {
                let json: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(&report).ok()?).ok()?;
                let drc = &json["validation"]["kicad_drc"];
                Some(drc["errors"].as_u64()? + drc["unconnected"].as_u64()?)
            };
            let pcb = out.join(format!("{stem}.kicad_pcb"));
            let tries: u64 = if child.is_some() { 1 } else { 3 };
            // The sizes are tried side by side, each in a process of its own,
            // and the smallest that routes clean is kept: the same board the
            // one-after-another loop below ends on, in the time of its
            // slowest try. When no size routed clean, the loop below starts at
            // its last step, the placer without the anneal.
            let at_once = if child.is_none() && !sizes.is_empty() {
                export_sizes_at_once(
                    &out,
                    &stem,
                    sizes.len(),
                    tries,
                    NEAR_MISS,
                    verification_report.as_deref(),
                )
            } else {
                SizesAtOnce::NotRun
            };
            if let SizesAtOnce::Done(code) = at_once {
                Ok(code)
            } else {
                let mut tier = if matches!(at_once, SizesAtOnce::NoneClean) {
                    sizes.len()
                } else {
                    0
                };
                loop {
                    let size = sizes.get(tier).copied();
                    synth_place::set_placement_size(size);
                    synth_place::set_anneal_off(size.is_none());
                    let last = tier >= sizes.len();
                    // Several seeds per size, each routed until one is clean;
                    // its folder is put back where the export writes.
                    let attempts = if last { 1 } else { tries };
                    let mut best: Option<(f64, std::path::PathBuf, anyhow::Result<u8>)> = None;
                    let mut final_outcome = None;
                    let mut refused = false;
                    for attempt in 0..attempts {
                        synth_place::set_placement_seed(attempt + seed_base);
                        let _ = std::fs::remove_file(&report);
                        let outcome = export_kicad(
                            &input,
                            registry.as_deref(),
                            user_registry.as_deref(),
                            strict_registry,
                            &out,
                            profile.as_deref(),
                            cost_report.as_deref(),
                            corrections.as_deref(),
                            synth_kicad::FabRequest {
                                gerbers,
                                drill,
                                step,
                            },
                            validate_erc,
                            pcb_only,
                            pnp,
                            verification_report.as_deref(),
                            force,
                            repair_footprints,
                            dry_run,
                            spacing,
                            safe,
                            allow_unverified_parts,
                            autoroute,
                            router,
                            freerouting_jar.as_deref(),
                            freerouting_java.as_deref(),
                            fastroute_binary.as_deref(),
                            oxitrace_binary.as_deref(),
                            tau_binary.as_deref(),
                            trouting_repo.as_deref(),
                            trouting_python.as_deref(),
                            pcb_router_binary.as_deref(),
                            pcb_router_python.as_deref(),
                            kicad_routing_tools_repo.as_deref(),
                            kicad_routing_tools_python.as_deref(),
                            krt_escalation,
                            krt_fab_tier,
                            krt_fab_overrides.as_deref(),
                            krt_same_net_pad_clearance,
                            krt_via_cost,
                            krt_allow_via_in_pad,
                            krt_fast,
                            fine_pitch_advisory,
                            best_of,
                            allow_incomplete,
                            place_route_iterate,
                            place_route_budget_secs,
                            dfm_gate,
                        );
                        let clean = routed_clean();
                        // No routing report: the export was refused before it
                        // routed, or was asked not to route. Another size changes
                        // neither, and a refusal is the answer. Nor does it
                        // bring a missing router.
                        let missing = std::fs::read_to_string(&report)
                            .ok()
                            .and_then(|text| serde_json::from_str(&text).ok())
                            .is_some_and(|json| router_missing(&json));
                        if missing || !report.exists() {
                            final_outcome = Some(outcome);
                            refused = true;
                            break;
                        }
                        if last {
                            final_outcome = Some(outcome);
                            break;
                        }
                        let area = kicad_pcb_area_mm2(&pcb).unwrap_or(f64::MAX);
                        eprintln!(
                            "placement: size {tier}, try {attempt}: {} {:.0} mm2",
                            if clean { "routed clean" } else { "not clean" },
                            area
                        );
                        if clean && best.as_ref().is_none_or(|(kept, _, _)| area < *kept) {
                            let keep = next_to(&out, &format!(".try{tier}-{attempt}"));
                            let _ = std::fs::remove_dir_all(&keep);
                            if copy_dir(&out, &keep).is_ok() {
                                if let Some((_, old, _)) = best.take() {
                                    let _ = std::fs::remove_dir_all(old);
                                }
                                best = Some((area, keep, outcome));
                            }
                            // The first clean board is the answer: the other
                            // seeds of the size came within a percent of it and
                            // tripled the time.
                            break;
                        }
                        let far = !clean && problems().is_none_or(|n| n > NEAR_MISS);
                        if !clean && (attempt + 1 == attempts || far) && best.is_none() {
                            final_outcome = Some(outcome);
                        }
                        if far {
                            break;
                        }
                    }
                    if let Some((area, keep, outcome)) = best {
                        if let Err(error) = deliver(&keep, &out, &stem, None) {
                            break Err(anyhow::anyhow!(
                                "could not write {}: {error}",
                                out.display()
                            ));
                        }
                        eprintln!("placement: kept size {tier}, {area:.0} mm2");
                        break outcome;
                    }
                    let outcome = final_outcome.unwrap_or(Ok(1));
                    if last || refused || child.is_some() {
                        break outcome;
                    }
                    eprintln!(
                        "placement: size {} (gaps {:?}, rim {} mm) gave no clean board in {attempts} tries; trying the next",
                        tier, sizes[tier].gaps, sizes[tier].rim_mm
                    );
                    tier += 1;
                }
            }
        }
        Command::Import { cmd } => match cmd {
            ImportCommand::Kicad {
                board,
                sch,
                out,
                registry,
                user_registry,
                json,
            } => import_kicad_board(
                &board,
                sch.as_deref(),
                &out,
                registry.as_deref(),
                user_registry.as_deref(),
                json,
            ),
        },
        Command::Fix {
            input,
            registry,
            smt,
            dry_run,
        } => fix(&input, registry.as_deref(), smt, dry_run),
        Command::Schema { kind } => schema(kind),
        Command::Layout {
            input,
            registry,
            pretty,
            score,
        } => dump_layout(&input, registry.as_deref(), pretty, score),
        Command::Place {
            input,
            registry,
            width,
            height,
            board_family,
            pretty,
        } => dump_place(
            &input,
            registry.as_deref(),
            width,
            height,
            board_family.as_deref(),
            pretty,
        ),
        Command::Route {
            input,
            registry,
            router,
            freerouting_jar,
            freerouting_java,
            fastroute_binary,
            oxitrace_binary,
            tau_binary,
            tau_span_vias,
            trouting_repo,
            trouting_python,
            pcb_router_binary,
            pcb_router_python,
            kicad_routing_tools_repo,
            kicad_routing_tools_python,
            krt_escalation,
            krt_fab_tier,
            krt_fab_overrides,
            krt_same_net_pad_clearance,
            krt_via_cost,
            krt_allow_via_in_pad,
            krt_fast,
            router_timeout,
            best_of,
            placement,
            copper_out,
            force,
            pretty,
        } => {
            let engines = Engines::for_route(router, best_of, placement.is_some());
            let mut options = router_options(
                router.unwrap_or(ExternalRouter::Fastroute),
                freerouting_jar.as_deref(),
                freerouting_java.as_deref(),
                fastroute_binary.as_deref(),
                oxitrace_binary.as_deref(),
                tau_binary.as_deref(),
                trouting_repo.as_deref(),
                trouting_python.as_deref(),
                pcb_router_binary.as_deref(),
                pcb_router_python.as_deref(),
                kicad_routing_tools_repo.as_deref(),
                kicad_routing_tools_python.as_deref(),
                krt_escalation,
                krt_fab_tier,
                krt_fab_overrides.as_deref(),
                krt_same_net_pad_clearance,
                krt_via_cost,
                krt_allow_via_in_pad,
                krt_fast,
                fine_pitch_advisory,
            )
            .with_timeout(router_timeout);
            options.tau_span_vias = tau_span_vias;
            if !force {
                options.synthesized_pads = SynthesizedPads::Refuse;
            }
            dump_route(
                &input,
                registry.as_deref(),
                router,
                &options,
                engines,
                placement.as_deref(),
                copper_out.as_deref(),
                pretty,
            )
        }
        Command::Assembly {
            board,
            placement,
            corrections,
            pretty,
        } => assembly(&board, placement.as_deref(), corrections.as_deref(), pretty),
        Command::Drc {
            input,
            registry,
            router,
            freerouting_jar,
            freerouting_java,
            fastroute_binary,
            oxitrace_binary,
            tau_binary,
            trouting_repo,
            trouting_python,
            pcb_router_binary,
            pcb_router_python,
            kicad_routing_tools_repo,
            kicad_routing_tools_python,
            krt_escalation,
            krt_fab_tier,
            krt_fab_overrides,
            krt_same_net_pad_clearance,
            krt_via_cost,
            krt_allow_via_in_pad,
            krt_fast,
            router_timeout,
            board,
            pretty,
        } => dump_drc(
            &input,
            registry.as_deref(),
            router,
            &router_options(
                router.unwrap_or(ExternalRouter::Fastroute),
                freerouting_jar.as_deref(),
                freerouting_java.as_deref(),
                fastroute_binary.as_deref(),
                oxitrace_binary.as_deref(),
                tau_binary.as_deref(),
                trouting_repo.as_deref(),
                trouting_python.as_deref(),
                pcb_router_binary.as_deref(),
                pcb_router_python.as_deref(),
                kicad_routing_tools_repo.as_deref(),
                kicad_routing_tools_python.as_deref(),
                krt_escalation,
                krt_fab_tier,
                krt_fab_overrides.as_deref(),
                krt_same_net_pad_clearance,
                krt_via_cost,
                krt_allow_via_in_pad,
                krt_fast,
                fine_pitch_advisory,
            )
            .with_timeout(router_timeout),
            board.as_deref(),
            pretty,
        ),
        Command::Routers {
            pretty,
            setup,
            engine,
        } => {
            if setup {
                setup_routers(engine.as_deref())
            } else {
                dump_routers(pretty)
            }
        }
        Command::Brief {
            input,
            out,
            registry,
        } => write_brief(&input, registry.as_deref(), &out),
        Command::Facts {
            input,
            kind,
            name,
            registry,
        } => print_fact(&input, registry.as_deref(), &kind, &name),
        Command::BuildBoard {
            input,
            placement,
            copper,
            out,
            registry,
        } => build_board(
            &input,
            registry.as_deref(),
            &placement,
            copper.as_deref(),
            &out,
        ),
        Command::Check {
            input,
            registry,
            router,
            fab,
            allow_unverified_parts,
            override_exception,
            authorized_by,
            json,
            evidence,
        } => match (authorized_by.as_deref(), override_exception.as_deref()) {
            (Some(who), Some(why)) => match release::Exception::new(who, why) {
                Ok(exception) => check(
                    &input,
                    registry.as_deref(),
                    router,
                    fab,
                    allow_unverified_parts,
                    Some(&exception),
                    json,
                    evidence.as_deref(),
                ),
                Err(e) => Err(anyhow::anyhow!("{e}")),
            },
            _ => check(
                &input,
                registry.as_deref(),
                router,
                fab,
                allow_unverified_parts,
                None,
                json,
                evidence.as_deref(),
            ),
        },
        Command::Requirements {
            input,
            registry,
            board,
            json,
        } => requirements(&input, registry.as_deref(), board.as_deref(), json),
        Command::Mcp {
            stdio,
            sse,
            port,
            registry,
        } => run_mcp(stdio, sse, port, registry),
        Command::SupplyChain {
            input,
            registry,
            format,
        } => supply_chain(&input, registry.as_deref(), format),
        Command::ProcurementLock {
            input,
            registry,
            variant,
            out,
            disposition,
        } => procurement_lock(
            &input,
            registry.as_deref(),
            variant.as_deref(),
            out.as_deref(),
            &disposition,
        ),
        Command::Cost { input, out } => cost_report(&input, out.as_deref()),
        Command::Render {
            input,
            out,
            quality,
            side,
            width,
            height,
            registry,
            svg,
        } => render(
            &input,
            &out,
            quality,
            &side,
            width,
            height,
            registry.as_deref(),
            svg,
        ),
        Command::Capability { cmd } => capability_cmd(&cmd),
        Command::Module { cmd, modules } => module_cmd(cmd, modules.as_deref()),
        Command::Registry {
            cmd,
            registry,
            user_registry,
            strict,
        } => registry_cmd(cmd, registry.as_deref(), user_registry.as_deref(), strict),
        Command::Part {
            cmd,
            registry,
            user_registry,
        } => part_cmd(cmd, registry.as_deref(), user_registry.as_deref()),
        Command::Init { client } => init_agents(client),
        Command::Status { client, json } => agent_status(client, json),
        Command::Uninstall { client } => uninstall_agents(client),
    };

    match result {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            error!("{e}");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

const CAPABILITY_COMMANDS: [&str; 22] = [
    "validate",
    "sim",
    "dump-ast",
    "dump-ir",
    "copper",
    "export-kicad",
    "fix",
    "schema",
    "layout",
    "place",
    "route",
    "drc",
    "check",
    "mcp",
    "supply-chain",
    "procurement-lock",
    "cost",
    "render",
    "capability",
    "registry",
    "part",
    "module",
];

type CapabilityLimit = (&'static str, Option<&'static str>, &'static str);

const UNSUPPORTED: &[CapabilityLimit] = &[
    // A command-level limit, not a language constraint: `constraint` is
    // reserved for netclass/diff_pair/keepout attribute names.
    (
        "spice_simulation",
        None,
        "`synth sim` runs an operating point, an AC decade sweep or a pulse-driven transient \
         only; DC-sweep analyses, pwl/sin sources, expression measures and vendor model \
         import are not implemented yet.",
    ),
    (
        "coupled_diff_pair_routing",
        Some("diff_pair.couple"),
        "`couple tight|loose` is parsed and recorded in the IR, but Synth does not keep the two \
         halves of a differential pair coupled or check that they are; that is left to the router.",
    ),
    (
        "library_silkscreen_limits",
        None,
        "Silkscreen owned by a library footprint is exported byte-for-byte so \
         `lib_footprint_mismatch` stays clean. A library stroke thinner than a \
         fabricator's legend minimum is reported by the DFM check but is not \
         rewritten; move the via or choose a footprint that meets the limit.",
    ),
    (
        "return_path_and_layer_transition_analysis",
        None,
        "Return paths, reference-plane continuity and signal layer transitions are not analysed.",
    ),
    (
        "inner_layer_impedance",
        None,
        "Only outer-layer microstrip is derived from the stackup, so stripline impedance is not \
         computed for any design net; synth_evaluate_thermal_si calculates it only from \
         caller-supplied dimensions.",
    ),
    (
        "split_ground_planes",
        None,
        "Each ground net gets its own unsplit full-board zone; split or segmented ground planes \
         are not designed.",
    ),
    (
        "thermal_relief_analysis",
        None,
        "Zone thermal-relief gap and spoke width are fixed export defaults, not analysed.",
    ),
    (
        "power_sequencing_and_power_good",
        None,
        "Enable ordering, power-good signals and sequencing timing are neither declared nor checked.",
    ),
    (
        "escape_pattern_and_direction",
        // No `constraint`: a limit names the attribute it qualifies, and there
        // is none to name here. `component.escape` exists — it is listed in
        // `routing_constraints` below — but this limit is not about `escape`.
        // It is about pattern and direction, which no attribute declares, so
        // pointing at `escape` would claim this limit qualifies something the
        // block can express.
        None,
        "A component's `escape` block picks the engine (`channel`, `underpad`), limits the \
         copper layers, or turns the escape off. What it cannot express is a pattern or a \
         direction: the engine's `--primary-escape`, `--force-escape-direction` and \
         `--layer-costs` are not reachable from a board, so which way a package fans out is the \
         engine's choice.",
    ),
];

const UNVERIFIED: &[CapabilityLimit] = &[
    (
        "diff_pair_impedance",
        Some("diff_pair.impedance"),
        "Used only on a declared stackup: an outer-layer microstrip width (and, for a true \
         differential pair, the gap between its legs) is derived and declared geometry is \
         checked, as an estimate. Inner-layer pairs are not verified.",
    ),
    (
        "rf_net_trace_width",
        None,
        "The native router still routes RF-named nets at a fixed 0.33 mm chosen by net name, and \
         ignores derived or declared widths; the width in the exported net class reaches only a \
         router that reads net classes.",
    ),
];

fn capability_limits(limits: &[CapabilityLimit]) -> Vec<serde_json::Value> {
    limits
        .iter()
        .map(|(id, constraint, summary)| {
            let mut entry = serde_json::json!({"id": id, "summary": summary});
            if let Some(constraint) = constraint {
                entry["constraint"] = serde_json::json!(constraint);
            }
            entry
        })
        .collect()
}

/// One manufacturer profile as the capability list reports it. The minimums are
/// read from the profile the validators and the exporter use, so the list cannot
/// report a constraint the checks no longer apply.
fn manufacturer_profile_entry(name: &str, layers: &[u32]) -> serde_json::Value {
    let profile = synth_drc::ManufacturerProfile::from_name(name);
    let mut entry = serde_json::json!({
        "name": name,
        "layers": layers,
        "min_trace_width_mm": synth_geometry::nm_to_mm(profile.min_trace_width_nm),
        "min_clearance_mm": synth_geometry::nm_to_mm(profile.min_copper_clearance_nm),
        "min_drill_mm": synth_geometry::nm_to_mm(profile.min_drill_diameter_nm),
    });
    if synth_drc::ManufacturerProfile::OFFERING_VIA_IN_PAD.contains(&name) {
        entry["offers"] = serde_json::json!(["via_in_pad"]);
    }
    entry
}

/// A finite spacing in the range the placer is tuned for.
fn parse_spacing_mm(value: &str) -> Result<f64, String> {
    let mm: f64 = value
        .parse()
        .map_err(|_| format!("`{value}` is not a number"))?;
    if !mm.is_finite() || mm <= 0.0 {
        return Err(format!(
            "spacing must be a positive finite number, got `{value}`"
        ));
    }
    Ok(mm)
}

fn capability_descriptor() -> serde_json::Value {
    let board_families = synth_place::board_family::PROFILES
        .iter()
        .map(|profile| {
            serde_json::json!({
                "name": profile.name,
                "description": profile.description,
                "layers": profile.layers,
                "width_mm": profile.width_mm,
                "height_mm": profile.height_mm,
                "edge_clearance_mm": profile.edge_clearance_mm
            })
        })
        .collect::<Vec<_>>();

    serde_json::json!({
        "schema_version": "1.3",
        "compiler": {
            "name": "synth",
            "version": env!("CARGO_PKG_VERSION")
        },
        "commands": CAPABILITY_COMMANDS.iter().map(|name| serde_json::json!({
            "name": name,
            "available": true
        })).collect::<Vec<_>>(),
        "physical_stages": [
            {"name": "layout", "evidence": ["layout_ir"]},
            {"name": "placement", "evidence": ["placement_ir", "placement_hash"]},
            {"name": "routing", "evidence": ["routing_ir", "routing_hash"]},
            {"name": "simulation", "evidence": ["sim_report", "sim_status"]},
            {"name": "drc", "evidence": ["drc_report", "drc_status"]},
            {"name": "kicad_export", "evidence": ["artifact_hashes", "archive_sha256"]}
        ],
        "manufacturer_profiles": [
            manufacturer_profile_entry("jlc-standard", &[2, 4]),
            manufacturer_profile_entry("pcbway-standard", &[2, 4]),
            manufacturer_profile_entry("oshpark-4layer", &[4]),
            manufacturer_profile_entry("jlc-filled-via", &[2, 4]),
            manufacturer_profile_entry("jlc-advanced", &[4, 6]),
        ],
        "language": {
            "syntax_version": "1.0",
            "statements": ["board", "import", "layers", "manufacturer", "revision", "schematic", "component", "connect", "net", "power", "module", "interface", "bus", "use", "bind", "netclass", "keepout", "stackup", "requires", "group", "sheet", "variant", "placement", "minimum", "limits", "area"],
            "attributes": ["company", "legends", "notes", "dnp", "prefix", "param", "as", "class", "diff_pair", "impedance", "trace_width", "clearance", "radius", "copper", "insulator", "er", "material", "value", "tolerance", "voltage", "power_rating", "dielectric", "description", "lcsc_pn", "mpn", "spacing"],
            "endpoint_forms": ["component.pin", "named_net", "bus.member"]
        },
        "geometry_and_constraints": {
            "board_dimensions": {
                "source": "placement_cli_options",
                "width": {"option": "--width", "unit": "mm", "paired_with": "height"},
                "height": {"option": "--height", "unit": "mm", "paired_with": "width"}
            },
            "layer_count": {"statement": "layers", "type": "integer", "min": 1, "max": 64},
            "placement_spacing": {
                "statement": "placement",
                "body": "placement { spacing = 2.0mm }",
                "setting": "spacing",
                "type": "number",
                "unit": "mm",
                "min": 1.0,
                "max": 5.0,
                "option": "--spacing",
                "notes": "least courtyard-to-courtyard gap between any two parts; the export margin sweep uses it as a floor"
            },
            "schematic_page": {
                "statement": "schematic",
                "body": "schematic { paper = \"A4\" }",
                "setting": "paper",
                "accepted": ["A5", "A4", "A3", "A2", "A1", "A0"],
                "default": "A4",
                "type": "string",
                "notes": "The requested page is used as-is; it is enlarged only when the content does not fit. A5 is selectable but never auto-fitted."
            },
            "schematic_overflow": {
                "statement": "schematic",
                "body": "schematic { paper = \"A4\" overflow = \"grow\" }",
                "setting": "overflow",
                "accepted": ["grow", "hierarchy"],
                "default": "grow",
                "type": "string",
                "aliases": {"hierarchy": ["hierarchical", "sheets"]},
                "notes": "grow climbs A4->A3->A2->A1->A0 then splits into a sheet hierarchy; hierarchy caps growth at the requested page and splits as soon as the content no longer fits."
            },
            "stackup": {
                "statement": "stackup",
                "body": "stackup { copper 0.035mm insulator 1.5mm er 4.4 material \"FR4\" copper 0.035mm }",
                "entries": ["copper", "insulator"],
                "copper": {"required": ["thickness"]},
                "insulator": {"required": ["er"], "optional": ["material"]},
                "units": ["mm", "mil"],
                "order": "top to bottom; copper first, alternating, copper last",
                "export": "written to the .kicad_pcb setup/stackup section; board thickness becomes the stack total",
                "default": "none: without a block the board exports the exporter's default thickness and no stackup section",
                "notes": "No fabricator presets are shipped; every value is declared by the design. A diff_pair impedance derives its net class trace width (and, for a true pair, its gap) from the first copper and insulator layers."
            },
            "routing_constraints": {
                "netclass": ["trace_width", "clearance", "color", "impedance", "current", "plane", "plane_on", "max_length", "max_skew", "via_diameter", "via_drill", "edge_rate", "layers", "voltage", "protection", "target_length", "reference"],
                "diff_pair": ["impedance", "max_skew", "couple"],
                "keepout": ["radius", "anchor", "at", "layers", "allow"],
                "component": ["placement_hint", "escape"],
                "requires": ["via_in_pad", "double_sided_assembly"]
            },
            "fabrication_processes": {
                "declared_by": "requires <process>",
                "offered_by": "the manufacturer profile the board's `manufacturer` resolves to",
                "processes": {
                    "via_in_pad": "the process fills and caps a via drilled inside an SMD pad, which at fine pitch is the only escape the geometry leaves",
                    "double_sided_assembly": "the assembly house places parts on both sides of the board; the placer splits the parts between the sides so each carries the same courtyard area"
                },
                "profiles_offering_via_in_pad": ["jlc-filled-via", "jlc-advanced"],
                "profiles_offering_double_sided_assembly": ["jlc-standard", "jlc-filled-via", "jlc-advanced"],
                "gate": "E-SYNTH-PROCESS-002: a requirement the declared tier does not offer is an error, so a requirement is never a permission on its own",
                "via_geometry": "netclass via_diameter / via_drill reach the exported net class; E-SYNTH-PROCESS-003 checks both against the profile's drill and annular-ring floors",
                "escape": "dense grid arrays (three pad rows and three columns, at or below 1.3 mm pitch) are escaped before routing by KiCadRoutingTools, with the escape via sized from the declared process floor and the fabrication tier pinned to it. A component's `escape { method … layers … }` block overrides the engine and layers, and `escape { off }` leaves a package to the general router; pattern and direction are not declarable, see the escape_pattern_and_direction limit",
                "override": "--krt-allow-via-in-pad permits via-in-pad in the fabrication gate without a declared requirement or a capable tier; it is an operator taking responsibility for one panel, not a process answer"
            },
            "units": ["mm", "mil", "ohm", "kohm", "mohm", "v", "mv", "a", "ma", "mhz", "ghz", "pf", "nf", "uf"]
        },
        "board_family_profiles": {
            "available": true,
            "source": "synth-place::board_family",
            "families": board_families
        },
        "unsupported": capability_limits(UNSUPPORTED),
        "unverified": capability_limits(UNVERIFIED)
    })
}

/// The module library: `--modules`, else `registry/modules` here or in an
/// ancestor directory, else the one this build ships.
fn modules_dir(explicit: Option<&Path>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir.to_path_buf();
    }
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let candidate = dir.join("registry").join("modules");
            if candidate.is_dir() {
                return candidate;
            }
        }
    }
    synth_registry::reference_modules::default_modules_dir()
}

fn split_pair(text: &str, what: &str) -> anyhow::Result<(String, String)> {
    text.split_once('=')
        .map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
        .ok_or_else(|| anyhow::anyhow!("`{text}` is not {what}"))
}

fn module_cmd(cmd: ModuleCommand, modules: Option<&Path>) -> anyhow::Result<u8> {
    use synth_registry::reference_modules::{Instantiation, instantiate, load_modules, search};
    let library = load_modules(&modules_dir(modules))?;
    match cmd {
        ModuleCommand::List { query, json } => {
            let hits = search(&library, &query.join(" "));
            if json {
                serde_json::to_writer_pretty(std::io::stdout(), &hits)?;
                println!();
            } else {
                for m in hits {
                    println!("{:<22} {:<8} {}", m.id, m.version, m.title);
                    println!("{:<22} {:<8} from {}", "", "", m.provenance.source);
                }
            }
            Ok(EXIT_SUCCESS)
        }
        ModuleCommand::Show { id, json } => {
            let Some(m) = library.iter().find(|m| m.id == id) else {
                anyhow::bail!("no reference module `{id}`; `synth module list` shows them");
            };
            if json {
                serde_json::to_writer_pretty(std::io::stdout(), m)?;
                println!();
                return Ok(EXIT_SUCCESS);
            }
            println!("{} {} — {}", m.id, m.version, m.title);
            println!(
                "{}
",
                m.description
            );
            println!("source:    {}", m.provenance.source);
            println!("section:   {}", m.provenance.section);
            println!(
                "reference: {}
",
                m.provenance.reference_design
            );
            println!("ports:");
            for p in &m.ports {
                println!("  {:<8} {:<14} {}", p.name, p.ty, p.description);
            }
            println!("params:");
            for p in &m.params {
                let range = p.range.as_deref().unwrap_or("");
                let fixed = if p.fixed { "fixed" } else { range };
                println!(
                    "  {:<8} {:<10} {:<14} {}",
                    p.name, p.default, fixed, p.description
                );
            }
            for note in &m.notes {
                println!("note: {note}");
            }
            println!(
                "
{}",
                m.source
            );
            Ok(EXIT_SUCCESS)
        }
        ModuleCommand::Instantiate {
            id,
            design,
            label,
            bindings,
            params,
            deviations,
            dry_run,
        } => {
            let Some(m) = library.iter().find(|m| m.id == id) else {
                anyhow::bail!("no reference module `{id}`; `synth module list` shows them");
            };
            let request = Instantiation {
                label,
                bindings: bindings
                    .iter()
                    .map(|b| split_pair(b, "PORT=NET"))
                    .collect::<anyhow::Result<_>>()?,
                params: params
                    .iter()
                    .map(|p| split_pair(p, "PARAM=VALUE"))
                    .collect::<anyhow::Result<_>>()?,
                // `param=reason` only when the left side names a parameter;
                // anything else is an instance-level reason, `=` and all.
                deviations: deviations
                    .iter()
                    .map(|d| match d.split_once('=') {
                        Some((param, reason))
                            if m.params.iter().any(|p| p.name == param.trim()) =>
                        {
                            (param.trim().to_string(), reason.trim().to_string())
                        }
                        _ => (String::new(), d.clone()),
                    })
                    .collect(),
            };
            let text = std::fs::read_to_string(&design)?;
            let out = instantiate(&text, m, &request)?;
            if dry_run {
                print!("{out}");
            } else {
                std::fs::write(&design, out)?;
                println!(
                    "added {} as {} to {}",
                    m.module,
                    request.label,
                    design.display()
                );
            }
            Ok(EXIT_SUCCESS)
        }
    }
}

fn capability_cmd(cmd: &CapabilityCommand) -> anyhow::Result<u8> {
    match cmd {
        CapabilityCommand::List { json: true } => {
            serde_json::to_writer_pretty(std::io::stdout(), &capability_descriptor())?;
            println!();
        }
        CapabilityCommand::List { json: false } => {
            println!("COMMAND              AVAILABLE");
            println!("-------------------- ---------");
            for command in CAPABILITY_COMMANDS {
                println!("{command:<20} yes");
            }
            println!();
            println!("PHYSICAL STAGES: layout, placement, routing, simulation, drc, kicad_export");
            println!(
                "BOARD FAMILY PROFILES: {} shipped",
                synth_place::board_family::PROFILES.len()
            );
            for (heading, limits) in [("UNSUPPORTED", UNSUPPORTED), ("UNVERIFIED", UNVERIFIED)] {
                println!();
                println!("{heading}:");
                for (id, _, summary) in limits {
                    println!("  {id}: {summary}");
                }
            }
        }
    }

    Ok(EXIT_SUCCESS)
}

fn run_mcp(stdio: bool, sse: bool, port: u16, registry: Option<PathBuf>) -> anyhow::Result<u8> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("could not start tokio runtime: {e}"))?;

    if sse || !stdio {
        runtime.block_on(synth_mcp::run_sse_server(port, registry))?;
    } else {
        runtime.block_on(synth_mcp::run_stdio_server(registry))?;
    }
    Ok(EXIT_SUCCESS)
}

/// The proposal-and-release boundary used by the enterprise workflow. This deliberately
/// delegates each stage to the same CLI implementation used by agents and
/// humans, but captures their machine-readable results into one deterministic
/// report. No model, network, or project mutation is involved.
/// Design claims Synth cannot verify, read from the same board the gates see.
fn unverified_claims(
    source: &[u8],
    input: &Path,
    registry: Option<&Path>,
) -> anyhow::Result<Vec<String>> {
    let Ok(text) = std::str::from_utf8(source) else {
        return Ok(Vec::new());
    };
    let file = input.display().to_string();
    let parse = synth_parser::parse(text, file.clone());
    let Some(ast) = parse.ast.as_ref() else {
        return Ok(Vec::new());
    };
    let registry = load_registry(registry)?;
    let lowered = synth_ir::lower(ast, &registry, &file);
    Ok(lowered
        .board
        .as_ref()
        .map_or_else(Vec::new, release::unverified_claims))
}

fn check(
    input: &Path,
    registry: Option<&Path>,
    router: Option<ExternalRouter>,
    fab: bool,
    allow_unverified_parts: bool,
    exception: Option<&release::Exception>,
    json: bool,
    evidence: Option<&Path>,
) -> anyhow::Result<u8> {
    #![allow(clippy::too_many_lines)]
    if !input.is_file() {
        anyhow::bail!("input file {} does not exist", input.display());
    }
    let source = std::fs::read(input)?;
    let source_hash = sha256_hex(&source);
    // One identity for the revision every gate below evaluates.
    let (design_hash, design_empty) =
        synth_mcp::evidence::design_hash_of(input, registry).map_err(|e| anyhow::anyhow!("{e}"))?;

    // Evidence recorded for another revision is refused before any stage runs.
    let evidence_status = match evidence {
        Some(path) => {
            let recorded =
                synth_mcp::evidence::Evidence::read(path).map_err(|e| anyhow::anyhow!("{e}"))?;
            let staleness = recorded.staleness(&design_hash);
            if staleness.stale {
                let report = serde_json::json!({
                    "schema_version": "synth.check.v1",
                    "status": "stale_evidence",
                    "verdict": "INCOMPLETE",
                    "input": input.display().to_string(),
                    "design_hash": design_hash.sha256,
                    "evidence": {
                        "path": path.display().to_string(),
                        "recorded_verdict": recorded.verdict,
                        "staleness": staleness,
                    },
                });
                if json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!("STALE EVIDENCE {}", path.display());
                    println!("  recorded for: {}", staleness.recorded_hash);
                    println!("  design is now: {}", staleness.current_hash);
                    for (label, paths) in [
                        ("changed", &staleness.changed),
                        ("added", &staleness.added),
                        ("removed", &staleness.removed),
                    ] {
                        for p in paths {
                            println!("  {label}: {p}");
                        }
                    }
                }
                return Ok(EXIT_INCOMPLETE);
            }
            Some(serde_json::json!({
                "path": path.display().to_string(),
                "stale": false,
                "recorded_verdict": recorded.verdict,
            }))
        }
        None => None,
    };
    let exe = std::env::current_exe()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let work = std::env::temp_dir().join(format!("synth_check_{}_{}", std::process::id(), nonce));
    std::fs::create_dir_all(&work)?;

    let base = vec!["--jobs".to_string(), "1".to_string()];
    // An explicit `--router` is forwarded to the stages that generate copper.
    // Unset, no flag is passed and each stage resolves its own engine, so a
    // qualification run's `SYNTH_QUALIFY_ROUTER` pin stays authoritative.
    let router_args: Vec<String> = router.map_or_default(|engine| {
        let possible = engine
            .to_possible_value()
            .expect("a selected router has a clap value name");
        vec!["--router".to_string(), possible.get_name().to_string()]
    });

    let mut validate_args = base.clone();
    validate_args.extend([
        "validate".into(),
        "--format".into(),
        "json".into(),
        input.display().to_string(),
    ]);
    if let Some(dir) = registry {
        validate_args.extend(["--registry".into(), dir.display().to_string()]);
    }
    let budget = check_stage_budget_secs();
    let (validate_output, validate_timed_out) = run_check_child(&exe, &validate_args, budget)?;
    // Truncated or unparseable stdout is not a pass, and a reported parse
    // error inside otherwise valid JSON is not one either.
    let validate_parse_ok = validate_stdout_passed(&validate_output.stdout);
    let validate_json = serde_json::from_slice::<serde_json::Value>(&validate_output.stdout)
        .unwrap_or_else(|_| serde_json::json!({"diagnostics": [], "parse_error": true}));
    let validate_pass =
        !validate_timed_out && validate_output.status.success() && validate_parse_ok;
    let source_status = source_stage_status(validate_timed_out, validate_pass);

    let mut simulation = simulation_stage(&exe, input, registry, budget, &base, validate_pass);
    if let Ok(bytes) = std::fs::read(synth_sim::sidecar_path(input)) {
        simulation["testbench_sha256"] = serde_json::json!(sha256_hex(&bytes));
    }
    let sim_pass = matches!(simulation["status"].as_str(), Some("pass" | "skipped"));

    let (drc_json, drc_outcome, drc_timed_out) = if validate_pass {
        let mut drc_args = base.clone();
        drc_args.extend(["drc".into(), "--pretty".into(), input.display().to_string()]);
        if let Some(dir) = registry {
            drc_args.extend(["--registry".into(), dir.display().to_string()]);
        }
        drc_args.extend(router_args.iter().cloned());
        // The stage routes the board with the selected external engine and
        // then runs `kicad-cli pcb drc`, so its budget is the stage budget,
        // not a parse-and-print one.
        let (drc_output, timed_out) = run_check_child(&exe, &drc_args, budget)?;
        (
            serde_json::from_slice::<serde_json::Value>(&drc_output.stdout)
                .unwrap_or_else(|_| serde_json::json!({"status": "unknown", "parse_error": true})),
            if timed_out {
                PreFabDrc::Unknown
            } else {
                pre_fab_drc(&drc_output)
            },
            timed_out,
        )
    } else {
        (
            serde_json::json!({
                "status": "unknown",
                "reason": if validate_timed_out {
                    "source stage timed out"
                } else {
                    "source gate failed"
                },
            }),
            PreFabDrc::Unknown,
            false,
        )
    };

    let mut stages = serde_json::Map::new();
    stages.insert(
        "source".into(),
        serde_json::json!({
            "status": source_status,
            "result": validate_json,
        }),
    );
    stages.insert("simulation".into(), simulation);
    stages.insert(
        "drc".into(),
        serde_json::json!({
            "status": if !validate_pass || drc_timed_out {
                "unknown"
            } else {
                drc_outcome.stage_status()
            },
            "result": drc_json,
        }),
    );

    let drc_pass = drc_outcome.is_clean();
    let mut fab_pass = true;
    // Only a failed source gate skips the export.
    //
    // A DRC outcome of any kind does not: the export is the only thing that
    // produces the `kicad_drc` evidence, so skipping it on a violation or an
    // unrunnable check would replace a specific, counted diagnosis with
    // "upstream source or DRC gate failed" — or, worse, report an unknown
    // tool as a clean upstream stage. The export's own gate is fail-closed,
    // so running it on a dirty board cannot release anything; it writes into
    // this command's scratch directory either way.
    if fab && validate_pass {
        let export_dir = work.join("release");
        let verification_path = work.join("verification.json");
        let mut export_args = base.clone();
        export_args.extend([
            "export-kicad".into(),
            input.display().to_string(),
            "--out".into(),
            export_dir.display().to_string(),
            "--gerbers".into(),
            "--drill".into(),
            "--step".into(),
            "--pnp".into(),
            "--validate-erc".into(),
            "--verification-report".into(),
            verification_path.display().to_string(),
        ]);
        if let Some(dir) = registry {
            export_args.extend(["--registry".into(), dir.display().to_string()]);
        }
        if allow_unverified_parts {
            export_args.push("--allow-unverified-parts".into());
        }
        export_args.extend(router_args.iter().cloned());
        let (export_output, export_timed_out) = run_check_child(&exe, &export_args, budget)?;
        fab_pass = !export_timed_out && export_output.status.success();
        let native = std::fs::read_to_string(&verification_path)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());

        // The release gate's own question, distinct from both "did the export
        // succeed" and "was it natively verified": does this package carry
        // overrides nobody authorized?
        let release = release::ReleaseManifest::read_from(&export_dir)
            .ok()
            .map(|m| m.with_exception(exception.cloned()));
        let verdict = release.as_ref().map(release::ReleaseManifest::gate_verdict);
        if matches!(verdict, Some(release::GateVerdict::Rejected)) {
            fab_pass = false;
        }
        let mut artifacts = serde_json::Map::new();
        if export_dir.is_dir() {
            let mut files = Vec::new();
            let mut pending = vec![export_dir.clone()];
            while let Some(dir) = pending.pop() {
                for entry in std::fs::read_dir(dir)? {
                    let path = entry?.path();
                    if path.is_dir() {
                        pending.push(path);
                    } else {
                        let bytes = std::fs::read(&path)?;
                        let rel = path
                            .strip_prefix(&export_dir)
                            .unwrap_or(&path)
                            .to_string_lossy()
                            .to_string();
                        files.push((rel, sha256_hex(&bytes)));
                    }
                }
            }
            files.sort_by(|a, b| a.0.cmp(&b.0));
            for (path, hash) in files {
                artifacts.insert(path, serde_json::Value::String(hash));
            }
        }
        let status = manufacturing_status(fab_pass, export_timed_out, native.as_ref());
        fab_pass = status == "pass";
        let mut stage = serde_json::json!({
            "status": status,
            "artifacts": artifacts,
        });
        if export_timed_out {
            stage["reason"] = serde_json::json!("timeout");
            stage["detail"] = serde_json::json!("`export-kicad` exceeded its 120s budget");
        }
        if let Some(native) = native {
            stage["native"] = native;
        }
        if let Some(release) = &release {
            stage["release"] = serde_json::to_value(release)?;
            let verified = stage["native"]["release_ready"].as_bool().unwrap_or(false);
            stage["release_ready"] = serde_json::json!(release.release_ready && verified);
            // A timeout is the more fundamental reason, so it keeps the field.
            if matches!(verdict, Some(release::GateVerdict::Rejected)) && !export_timed_out {
                stage["reason"] = serde_json::json!("unauthorized_overrides");
            }
            if let Some(release::GateVerdict::AcceptedUnderException { authorized_by }) =
                verdict.as_ref()
            {
                stage["exception_authorized_by"] = serde_json::json!(authorized_by);
            }
        }
        stages.insert("manufacturing".into(), stage);
    } else if fab {
        fab_pass = false;
        stages.insert(
            "manufacturing".into(),
            serde_json::json!({"status": "unknown", "reason": "upstream source or DRC gate failed"}),
        );
    }

    // The requirements stage runs last, so a fab run can hold the size line
    // to the board it just exported.
    let exported_pcb = if fab {
        find_file_with_extension(&work.join("release"), "kicad_pcb")
    } else {
        None
    };
    let requirements_stage = requirements_stage(
        &exe,
        &base,
        input,
        registry,
        exported_pcb.as_deref(),
        budget,
    )?;
    let requirements_pass = requirements_stage["status"] != "fail";
    stages.insert("requirements".into(), requirements_stage);

    let pass = validate_pass && sim_pass && drc_pass && (!fab || fab_pass) && requirements_pass;
    let unverified = unverified_claims(&source, input, registry)?;
    let gates = check_gates(design_empty, &stages, &drc_json);
    let gate_report = synth_diagnostics::GateReport::new(gates);
    let mut report = serde_json::json!({
        "schema_version": "synth.check.v1",
        "status": if pass { "pass" } else { "fail" },
        "verdict": gate_report.verdict,
        "verdict_detail": {
            "failing_gates": gate_report.failing_gates,
            "blocked_gates": gate_report.blocked_gates,
            "summary": gate_report.summary,
        },
        "gates": gate_report.gates,
        "design_hash": design_hash.sha256,
        "design_hash_files": design_hash.files,
        "input": input.display().to_string(),
        "source_sha256": source_hash,
        "network": "not_used",
        "model": "not_used",
        "claims": {
            "unverified": unverified,
        },
        "stages": stages,
    });
    if let Some(evidence) = evidence_status {
        report["evidence"] = evidence;
    }
    let _ = std::fs::remove_dir_all(&work);

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{} {}", gate_report.verdict, input.display());
        if gate_report.verdict != synth_diagnostics::Verdict::Ready {
            println!("  {}", gate_report.summary);
        }
        let manufacturing = &report["stages"]["manufacturing"];
        for name in [
            "source",
            "simulation",
            "drc",
            "manufacturing",
            "requirements",
        ] {
            let Some(stage) = report["stages"].get(name) else {
                continue;
            };
            println!(
                "  {name}: {}",
                stage["status"].as_str().unwrap_or("unknown")
            );
            if name == "manufacturing" {
                for native in stage["native"]["stages"].as_array().into_iter().flatten() {
                    if let (true, Some(detail)) =
                        (native["status"] == "fail", native["detail"].as_str())
                    {
                        println!("    {}: {detail}", native["stage"].as_str().unwrap_or("?"));
                    }
                }
            }
        }
        println!(
            "  source_sha256: {}",
            report["source_sha256"].as_str().unwrap_or("")
        );
        for claim in report["claims"]["unverified"]
            .as_array()
            .into_iter()
            .flatten()
        {
            println!("  not verified: {}", claim.as_str().unwrap_or(""));
        }
        if let Some(release) = manufacturing["release"].as_object() {
            println!(
                "  release_ready: {}",
                manufacturing["release_ready"].as_bool().unwrap_or(false)
            );
            if let Some(overrides) = release.get("overrides").and_then(|o| o.as_array())
                && !overrides.is_empty()
            {
                println!("  {}", release::UNTRUSTED_BANNER);
                for record in overrides {
                    println!(
                        "    {} via {}",
                        record["code"].as_str().unwrap_or("?"),
                        record["flag"].as_str().unwrap_or("?")
                    );
                }
            }
        }
    }
    Ok(match gate_report.verdict {
        // The legacy pass flag must agree: READY never exits 0 on a failed stage.
        synth_diagnostics::Verdict::Ready if pass => EXIT_SUCCESS,
        synth_diagnostics::Verdict::Ready | synth_diagnostics::Verdict::NotReady => {
            EXIT_VALIDATION_ERRORS
        }
        synth_diagnostics::Verdict::Incomplete => EXIT_INCOMPLETE,
        synth_diagnostics::Verdict::Empty => EXIT_EMPTY,
    })
}

/// The `synth check` stages as gates.
///
/// A stage reported `unknown` — timed out, a tool missing, or skipped
/// because an earlier stage failed — is `blocked`, never a pass.
fn check_gates(
    design_empty: bool,
    stages: &serde_json::Map<String, serde_json::Value>,
    drc_json: &serde_json::Value,
) -> Vec<synth_diagnostics::Gate> {
    use synth_diagnostics::Gate;
    let mut gates: Vec<Gate> = Vec::new();
    if design_empty {
        gates.push(Gate::empty(
            "design",
            "the design has no components or nets",
        ));
    }
    let source_failed = stages.get("source").is_some_and(|s| s["status"] == "fail");
    for (name, stage) in stages {
        let status = stage["status"].as_str().unwrap_or("unknown");
        // `skipped` means the stage does not apply (no simulation sidecar, or
        // an upstream failure); it is not evidence and must not block.
        if status == "skipped" {
            continue;
        }
        // A stage skipped because the source gate failed sits behind that
        // failure; one that could not run for want of a tool is blocked.
        if name != "source" && source_failed && status == "unknown" {
            gates.push(
                Gate::after_failure(name.as_str(), "source")
                    .with_evidence(format!("stages.{name}")),
            );
            continue;
        }
        let reason = || -> String {
            if let Some(r) = stage["reason"]
                .as_str()
                .or_else(|| stage["result"]["reason"].as_str())
            {
                return r.to_string();
            }
            if name == "drc" && drc_json["state"] == "router_unavailable" {
                return format!(
                    "router '{}' is unavailable",
                    drc_json["engine"].as_str().unwrap_or("?")
                );
            }
            format!("the {name} stage could not be evaluated")
        };
        gates.push(
            match status {
                "pass" => Gate::pass(name.as_str()),
                "warn" => Gate::warn(name.as_str(), reason()),
                "fail" => Gate::fail(name.as_str(), format!("the {name} stage failed")),
                _ => Gate::blocked(name.as_str(), reason()),
            }
            .with_evidence(format!("stages.{name}")),
        );
    }
    gates
}

/// What the pre-fab `synth drc` run established, before the export runs.
///
/// Three states, not two. `synth drc` exits non-zero for any board that is
/// not fabricable, which includes one whose router could not run, so its
/// exit code cannot answer "did DRC find a violation?" on its own.
///
/// Only [`PreFabDrc::Unknown`] stops the export, and that is a deliberate
/// asymmetry with [`PreFabDrc::Violations`]. A violation does not stop it:
/// the export's own gate refuses a dirty board anyway, and that run is what
/// produces the `kicad_drc` evidence naming the violation and its count, so
/// skipping it would replace a specific diagnosis with "upstream gate
/// failed". An unrunnable check is the opposite case, because then only the
/// export's native stages can say *why* it was unrunnable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreFabDrc {
    /// DRC ran and found nothing blocking.
    Clean,
    /// DRC ran and found errors or unconnected items.
    Violations,
    /// DRC could not be performed, or the record is unreadable.
    Unknown,
}

impl PreFabDrc {
    fn is_clean(self) -> bool {
        matches!(self, Self::Clean)
    }

    fn stage_status(self) -> &'static str {
        match self {
            Self::Clean => "pass",
            Self::Violations => "fail",
            Self::Unknown => "unknown",
        }
    }
}

/// Run the sidecar, when there is one, and classify the result for `check`.
///
/// `skipped` is not evidence either way and does not block. `unknown` means
/// the sidecar exists but the simulator could not run, so it blocks just like
/// the other unknown physical stages. A spawned `synth sim` that cannot start
/// is one of those unknowns, not an error for the whole check.
fn simulation_stage(
    exe: &Path,
    input: &Path,
    registry: Option<&Path>,
    budget: u64,
    base: &[String],
    validate_pass: bool,
) -> serde_json::Value {
    if !validate_pass {
        return serde_json::json!({
            "status": "skipped",
            "reason": "source gate failed",
        });
    }
    let sidecar = synth_sim::sidecar_path(input);
    if std::fs::symlink_metadata(&sidecar).is_err() {
        return serde_json::json!({
            "status": "skipped",
            "reason": "no testbench sidecar",
        });
    }

    // Leave enough time for the simulator's own process-tree kill to run
    // before the supervisor's deadline; never less than 250 ms.
    let margin = std::time::Duration::from_secs(2).min(std::time::Duration::from_secs(budget) / 4);
    let sim_budget = std::cmp::max(
        std::time::Duration::from_secs(budget).saturating_sub(margin),
        std::time::Duration::from_millis(250),
    );
    let sim_budget = std::cmp::min(
        sim_budget,
        std::time::Duration::from_secs_f64(synth_sim::MAX_TIMEOUT_SECONDS),
    );
    let mut args = base.to_vec();
    args.extend([
        "sim".to_string(),
        "--json".to_string(),
        "--timeout".to_string(),
        format!("{:.3}", sim_budget.as_secs_f64()),
        input.display().to_string(),
    ]);
    if let Some(dir) = registry {
        args.extend(["--registry".to_string(), dir.display().to_string()]);
    }
    let invocation = match synth_router::process::run_cancellable(
        exe,
        &args,
        std::time::Duration::from_secs(budget),
        CHECK_STDOUT_CAP,
        None,
        None,
        synth_router::process::KillScope::ProcessTree,
    ) {
        Ok(invocation) => invocation,
        Err(error) => {
            return serde_json::json!({
                "status": "unknown",
                "reason": "simulation setup failed",
                "detail": format!("could not run `synth sim`: {}", error.detail),
            });
        }
    };
    if invocation.timed_out {
        return serde_json::json!({
            "status": "unknown",
            "reason": "timeout",
            "detail": "`synth sim` exceeded its stage budget",
        });
    }
    if invocation.output_truncated {
        return serde_json::json!({
            "status": "unknown",
            "reason": "unreadable simulation report",
            "detail": "`synth sim` output exceeded the report cap",
        });
    }

    let Ok(result) = serde_json::from_str::<serde_json::Value>(&invocation.stdout) else {
        return serde_json::json!({
            "status": "unknown",
            "reason": "unreadable simulation report",
            "stderr": invocation.stderr,
        });
    };
    let has_code = |code: &str| {
        result["diagnostics"].as_array().is_some_and(|diagnostics| {
            diagnostics
                .iter()
                .any(|diagnostic| diagnostic["code"] == code)
        })
    };
    // E-SYNTH-SIM-006 means ngspice itself errored or the log was unreadable,
    // so the run did not finish and is no evidence either way. A blocking
    // diagnostic alongside it is still a real failure and stays `fail`.
    if has_code(synth_sim::E_SYNTH_SIM_006)
        && !result["diagnostics"].as_array().is_some_and(|diagnostics| {
            diagnostics.iter().any(|diagnostic| {
                diagnostic["code"] != synth_sim::E_SYNTH_SIM_006
                    && matches!(diagnostic["severity"].as_str(), Some("error" | "fatal"))
            })
        })
    {
        return serde_json::json!({
            "status": "unknown",
            "reason": "simulator did not finish",
            "result": result,
        });
    }
    if invocation.succeeded() && result["passed"].as_bool() == Some(true) {
        // `passed` only means no blocking diagnostic. A testbench that
        // measures without asserting a limit verified nothing, and a report
        // without the count cannot prove one was checked; neither is evidence.
        if result["limits_checked"].as_u64().unwrap_or(0) == 0 {
            return serde_json::json!({
                "status": "unknown",
                "reason": "no limits checked",
                "detail": "the testbench measures values but asserts no min/max, so it is not evidence",
                "result": result,
            });
        }
        return serde_json::json!({"status": "pass", "result": result});
    }
    if let Some(error) = result["error"].as_str() {
        return serde_json::json!({
            "status": "unknown",
            "reason": "simulation setup failed",
            "detail": error,
            "result": result,
        });
    }
    if has_code(synth_sim::E_SYNTH_SIM_005) {
        return serde_json::json!({
            "status": "unknown",
            "reason": "timeout",
            "result": result,
        });
    }
    if has_code(synth_sim::E_SYNTH_SIM_001) {
        return serde_json::json!({
            "status": "unknown",
            "reason": "simulator unavailable",
            "result": result,
        });
    }
    serde_json::json!({"status": "fail", "result": result})
}

/// Classify a `synth drc` run record.
fn pre_fab_drc(output: &std::process::Output) -> PreFabDrc {
    let Ok(report) = serde_json::from_slice::<serde_json::Value>(&output.stdout) else {
        // No readable record: unresolved, not clean.
        return PreFabDrc::Unknown;
    };
    let counts = &report["validation"]["kicad_drc"];
    if counts.is_null() {
        return PreFabDrc::Unknown;
    }
    let errors = counts["errors"].as_u64().unwrap_or(0);
    let unconnected = counts["unconnected"].as_u64().unwrap_or(0);
    if errors == 0 && unconnected == 0 {
        PreFabDrc::Clean
    } else {
        PreFabDrc::Violations
    }
}

fn manufacturing_status(
    fab_pass: bool,
    timed_out: bool,
    native: Option<&serde_json::Value>,
) -> &'static str {
    if timed_out {
        return "unknown";
    }
    let native_unknown = native
        .and_then(|n| n["stages"].as_array())
        .is_some_and(|stages| {
            stages
                .iter()
                .any(|s| s["status"] == "unknown" && s["advisory"] != true)
        });
    if native_unknown {
        return "unknown";
    }
    if fab_pass { "pass" } else { "fail" }
}

fn registry_qualify(
    registry: &synth_registry::Registry,
    report_path: Option<&Path>,
    json: bool,
    only: Option<&str>,
    no_fail: bool,
    lcsc: bool,
) -> anyhow::Result<u8> {
    let facts = synth_layout::qualify_facts::InstalledKicad;
    let tool_version = format!("synth-cli {}", env!("CARGO_PKG_VERSION"));

    let mut subject = synth_registry::Registry::new();
    match only {
        Some(id) => {
            let part = registry
                .lookup(id)
                .ok_or_else(|| anyhow::anyhow!("no part `{id}` in the resolved registry"))?;
            subject.insert(part.clone());
        }
        None => {
            for (_, part) in registry.iter() {
                subject.insert(part.clone());
            }
        }
    }

    let mut report = synth_registry::qualify_registry(&subject, &facts, &facts, &tool_version);
    if lcsc {
        let records = synth_supply::ProductRecords::default_location();
        report = synth_registry::with_lcsc_checks(report, &subject, &|code| records.lookup(code));
    }

    if let Some(path) = report_path {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
        info!("wrote {}", path.display());
    } else if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_qualification(&report);
    }

    Ok(if no_fail || report.is_clean() {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

fn print_qualification(report: &synth_registry::QualificationReport) {
    use synth_registry::{CheckStatus, FindingLevel};

    for part in &report.parts {
        // A qualified part with review findings still has something to say;
        // only a part with nothing at all to report is skipped.
        if part.status == CheckStatus::Pass && part.review_findings().next().is_none() {
            continue;
        }
        println!("{} [{}]", part.part_id, part.status.as_str());
        for finding in part.findings() {
            let tag = match finding.level {
                FindingLevel::Blocking => "blocking",
                FindingLevel::Review => "review",
            };
            println!("  {tag} {}: {}", finding.code, finding.message);
            println!("    expected: {}", finding.expected);
            println!("    found:    {}", finding.found);
        }
        for check in part.unknown_checks() {
            println!(
                "  unknown {}: {}",
                check.name,
                check.unknown_reason.as_deref().unwrap_or("no reason given")
            );
        }
    }

    let s = &report.summary;
    println!(
        "{} part(s): {} qualified, {} blocked, {} unproven",
        s.total, s.qualified, s.blocked, s.unproven
    );
    if s.with_review_findings > 0 {
        println!(
            "{} qualified part(s) carry review findings; these are reported, not fatal",
            s.with_review_findings
        );
    }
    if s.unproven > 0 {
        println!(
            "unproven parts have checks that could not run; install KiCad or set \
             KICAD_FOOTPRINT_DIR / KICAD_SYMBOL_DIR"
        );
    }
}

fn structural_refusal(board: &synth_ir::Board) -> Option<String> {
    let facts = synth_layout::qualify_facts::InstalledKicad;
    let mut subject = synth_registry::Registry::new();
    for component in &board.components {
        if let Some(part) = component.part.as_ref() {
            subject.insert(part.clone());
        }
    }
    if subject.is_empty() {
        return None;
    }

    let report = synth_registry::qualify_registry(
        &subject,
        &facts,
        &facts,
        &format!("synth-cli {}", env!("CARGO_PKG_VERSION")),
    );

    let defective: Vec<&synth_registry::PartQualification> =
        report.structurally_defective().collect();
    if defective.is_empty() {
        return None;
    }

    let mut out = String::from(
        "error: [E-SYNTH-QUAL-000] refusing fab export: part definitions are wrong about \
         their physical package — a pin map that disagrees with the footprint or symbol, or a \
         pin whose declared role contradicts the package. That routes nets to the wrong pads, \
         which no flag should wave through.\n",
    );
    for part in defective {
        for finding in part.structural_defects() {
            use std::fmt::Write as _;
            let _ = writeln!(
                out,
                "  {} [{}]: {}\n    expected: {}\n    found:    {}",
                part.part_id, finding.code, finding.message, finding.expected, finding.found
            );
        }
    }
    out.push_str("Fix the part definitions, or run `synth registry qualify` for the full report.");
    Some(out)
}

/// Keep a bounded amount of a child's output without blocking it. `synth
/// check` parses stdout as JSON, so the cap is generous; stderr is diagnostic
/// and only the tail is needed. A truncated stdout makes the parse fail, which
/// fails the stage closed rather than accepting half a document.
const CHECK_STDOUT_CAP: usize = 16 * 1024 * 1024;
const CHECK_STDERR_CAP: usize = 1024 * 1024;

fn read_capped(pipe: &mut impl std::io::Read, cap: usize) -> (Vec<u8>, bool) {
    let mut kept = Vec::with_capacity(cap.min(64 * 1024));
    let mut chunk = vec![0_u8; 64 * 1024];
    let mut truncated = false;
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                let room = cap.saturating_sub(kept.len());
                if room > 0 {
                    kept.extend_from_slice(&chunk[..read.min(room)]);
                }
                if read > room {
                    truncated = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    (kept, truncated)
}

/// The per-stage child budget of `synth check`.
///
/// The gate routes real boards through its DRC stage now, and a reference
/// board's external route takes minutes, so the release matrix can raise the
/// budget with `SYNTH_CHECK_STAGE_BUDGET_SECS` without editing the command.
/// An unparsable or non-positive value keeps the default, exactly like the
/// other `SYNTH_*` budgets.
fn check_stage_budget_secs() -> u64 {
    std::env::var("SYNTH_CHECK_STAGE_BUDGET_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or(120)
}

/// The source stage's status. A stage that timed out did not fail the design:
/// it did not run, so it is `unknown` and the gate folds to Incomplete (exit
/// 3), as the documented exit table says, not ValidationErrors (exit 1).
fn source_stage_status(timed_out: bool, passed: bool) -> &'static str {
    if timed_out {
        "unknown"
    } else if passed {
        "pass"
    } else {
        "fail"
    }
}

/// The `requirements` stage of `synth check`: the report, as a gate status.
///
/// Unverified lines are a warning, not a blocked gate: a requirement no check
/// can prove yet must stay visible, but stating it must not make a board
/// harder to release than leaving it out.
fn requirements_stage(
    exe: &Path,
    base: &[String],
    input: &Path,
    registry: Option<&Path>,
    exported_pcb: Option<&Path>,
    budget: u64,
) -> anyhow::Result<serde_json::Value> {
    let mut args = base.to_vec();
    args.extend([
        "requirements".into(),
        "--json".into(),
        input.display().to_string(),
    ]);
    if let Some(dir) = registry {
        args.extend(["--registry".into(), dir.display().to_string()]);
    }
    if let Some(pcb) = exported_pcb {
        args.extend(["--board".into(), pcb.display().to_string()]);
    }
    let (output, timed_out) = run_check_child(exe, &args, budget)?;
    let report = serde_json::from_slice::<serde_json::Value>(&output.stdout).ok();
    let Some(report) = report.filter(|_| !timed_out) else {
        return Ok(serde_json::json!({
            "status": "unknown",
            "reason": "the requirements report could not be produced",
        }));
    };
    if report["status"] == "does_not_lower" {
        return Ok(serde_json::json!({
            "status": "unknown",
            "reason": "the design does not lower",
        }));
    }
    if report["stated"] == false {
        return Ok(serde_json::json!({"status": "skipped"}));
    }
    let violated = report["violated"].as_u64().unwrap_or(0);
    let unverified = report["unverified"].as_u64().unwrap_or(0);
    let status = if violated > 0 {
        "fail"
    } else if unverified > 0 {
        "warn"
    } else {
        "pass"
    };
    let mut stage = serde_json::json!({"status": status, "result": report});
    if status == "warn" {
        stage["reason"] =
            serde_json::json!(format!("{unverified} requirement(s) are not proven yet"));
    }
    Ok(stage)
}

/// The first file under `dir` with `extension`, or `None`.
fn find_file_with_extension(dir: &Path, extension: &str) -> Option<PathBuf> {
    let mut pending = vec![dir.to_path_buf()];
    let mut found: Vec<PathBuf> = Vec::new();
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == extension) {
                found.push(path);
            }
        }
    }
    found.sort();
    found.into_iter().next()
}

fn run_check_child(
    exe: &Path,
    args: &[String],
    timeout_seconds: u64,
) -> anyhow::Result<(std::process::Output, bool)> {
    let mut child = ProcessCommand::new(exe)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    // Each pipe is drained by its own thread, which is what keeps the loop
    // below honest. A child that fills a pipe buffer blocks in `write` until
    // someone reads it, and a parent that only polls `try_wait` never does:
    // the child then never exits, the budget expires, and the output the
    // stage was run to collect is lost. `synth validate --format json`
    // passes the 64 KiB a pipe holds on an ordinary board, so this is
    // reached by real designs rather than pathological ones.
    //
    // Drain into a bounded buffer and keep reading after the cap, so a
    // verbose child never blocks on a full pipe and never grows the parent
    // without limit. A stdout that hit the cap is marked in stderr; the JSON
    // parse then fails the stage rather than accepting a partial document.
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel();
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (buf, truncated) = match stdout_pipe.as_mut() {
            Some(pipe) => read_capped(pipe, CHECK_STDOUT_CAP),
            None => (Vec::new(), false),
        };
        let _ = stdout_tx.send((buf, truncated));
    });
    std::thread::spawn(move || {
        let (buf, _) = match stderr_pipe.as_mut() {
            Some(pipe) => read_capped(pipe, CHECK_STDERR_CAP),
            None => (Vec::new(), false),
        };
        let _ = stderr_tx.send(buf);
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_seconds);
    let mut timed_out = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            timed_out = true;
            break child.wait()?;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };

    // The readers are collected over a channel rather than joined, because
    // killing the child does not always close the pipes: anything it spawned
    // inherits the write ends and can hold them open well past the budget.
    // Joining would then wait for the grandchild and defeat the timeout.
    // A reader that misses the grace period is left detached with whatever
    // it had; on the ordinary path the child has exited, both pipes are at
    // EOF, and both arrive at once.
    let grace = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let collect = |rx: &std::sync::mpsc::Receiver<Vec<u8>>| {
        rx.recv_timeout(grace.saturating_duration_since(std::time::Instant::now()))
            .unwrap_or_default()
    };
    let (stdout, stdout_truncated) = stdout_rx
        .recv_timeout(grace.saturating_duration_since(std::time::Instant::now()))
        .unwrap_or_default();
    let mut stderr = collect(&stderr_rx);
    if stdout_truncated {
        use std::io::Write as _;
        let _ = writeln!(
            stderr,
            "child stdout exceeded {CHECK_STDOUT_CAP} bytes and was truncated"
        );
    }

    Ok((
        std::process::Output {
            status,
            stdout,
            stderr,
        },
        timed_out,
    ))
}

/// Handler for `synth registry {path,list,doctor}` (Phase 15, R15.2).
fn registry_cmd(
    cmd: RegistryCommand,
    registry: Option<&Path>,
    user_registry: Option<&Path>,
    strict: bool,
) -> anyhow::Result<u8> {
    let user = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir);

    match cmd {
        RegistryCommand::Install { dir } => {
            let target_dir = dir
                .map(|d| d.join("parts"))
                .or_else(|| synth_registry::shipped_registry_dir().map(|d| d.join("parts")))
                .ok_or_else(|| {
                    anyhow::anyhow!("no install target: pass --dir or set XDG_DATA_HOME/HOME")
                })?;
            let count = synth_registry::write_embedded_seed(&target_dir)
                .map_err(|e| anyhow::anyhow!("install failed: {e}"))?;
            println!("installed {count} seed parts into {}", target_dir.display());
            println!(
                "resolution order: --registry > SYNTH_REGISTRY > ./registry/parts (with \
                 ancestors) > this directory > embedded seed"
            );
            Ok(EXIT_SUCCESS)
        }
        RegistryCommand::Path => {
            match resolve_tier1(registry) {
                Tier1Source::Dir(dir) => println!("tier1 (shipped): {}", dir.display()),
                Tier1Source::Embedded => {
                    println!("tier1 (shipped): <embedded seed registry>");
                    println!(
                        "                 (no registry/parts found; pass --registry, set \
                         SYNTH_REGISTRY, run from a synth checkout, or run \
                         `synth registry install`)"
                    );
                }
            }
            match &user {
                Some(u) => println!("tier2 (user):    {}", u.display()),
                None => println!(
                    "tier2 (user):    <not configured; set SYNTH_USER_REGISTRY_DIR or XDG_DATA_HOME>"
                ),
            }
            Ok(EXIT_SUCCESS)
        }
        RegistryCommand::Manifest { output, verify } => match resolve_tier1(registry) {
            Tier1Source::Dir(dir) => registry_manifest(&dir, output.as_deref(), verify.as_deref()),
            Tier1Source::Embedded => anyhow::bail!(
                "registry manifest requires an on-disk registry — only the embedded \
                     seed was found; run from a synth checkout or pass --registry"
            ),
        },
        RegistryCommand::Capabilities {
            role,
            family,
            lanes,
            package,
            pitch_mm,
            min_evidence,
            limit,
        } => {
            if lanes == Some(0) {
                anyhow::bail!("--lanes must be greater than zero");
            }
            if pitch_mm.is_some_and(|pitch| !pitch.is_finite() || pitch <= 0.0) {
                anyhow::bail!("--pitch-mm must be a finite number greater than zero");
            }
            let res = match (resolve_tier1(registry), user.as_deref()) {
                (Tier1Source::Dir(dir), Some(u)) if u.exists() => {
                    synth_registry::load_tiered(&dir, u, strict)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Dir(dir), _) => synth_registry::LoadResult {
                    registry: synth_registry::load_dir(&dir)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?,
                    warnings: Vec::new(),
                },
                (Tier1Source::Embedded, Some(u)) if u.exists() => {
                    synth_registry::load_user_overlay(
                        synth_registry::embedded_registry().clone(),
                        u,
                        strict,
                    )
                    .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Embedded, _) => synth_registry::LoadResult {
                    registry: synth_registry::embedded_registry().clone(),
                    warnings: Vec::new(),
                },
            };
            emit_registry_warnings(&res.warnings);
            let role = role
                .map(|value| {
                    value
                        .parse::<synth_registry::PlatformRole>()
                        .map_err(anyhow::Error::msg)
                })
                .transpose()?;
            let min_evidence = min_evidence
                .map(|value| {
                    value
                        .parse::<synth_registry::EvidenceLevel>()
                        .map_err(anyhow::Error::msg)
                })
                .transpose()?;
            let manifest = synth_registry::search_platform_capabilities(
                &res.registry,
                synth_registry::PlatformQuery {
                    role,
                    family,
                    min_lanes: lanes,
                    package,
                    pitch_mm,
                    min_evidence,
                },
                limit,
            );
            println!("{}", serde_json::to_string_pretty(&manifest)?);
            Ok(EXIT_SUCCESS)
        }
        RegistryCommand::Qualify { .. } => {
            let res = match (resolve_tier1(registry), user.as_deref()) {
                (Tier1Source::Dir(dir), Some(u)) if u.exists() => {
                    synth_registry::load_tiered(&dir, u, strict)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Dir(dir), _) => synth_registry::LoadResult {
                    registry: synth_registry::load_dir(&dir)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?,
                    warnings: Vec::new(),
                },
                (Tier1Source::Embedded, Some(u)) if u.exists() => {
                    synth_registry::load_user_overlay(
                        synth_registry::embedded_registry().clone(),
                        u,
                        strict,
                    )
                    .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Embedded, _) => synth_registry::LoadResult {
                    registry: synth_registry::embedded_registry().clone(),
                    warnings: Vec::new(),
                },
            };
            let RegistryCommand::Qualify {
                report,
                json,
                part,
                no_fail,
                lcsc,
            } = cmd
            else {
                unreachable!("matched Qualify above")
            };
            registry_qualify(
                &res.registry,
                report.as_deref(),
                json,
                part.as_deref(),
                no_fail,
                lcsc,
            )
        }
        RegistryCommand::List | RegistryCommand::Doctor => {
            let res = match (resolve_tier1(registry), user.as_deref()) {
                (Tier1Source::Dir(dir), Some(u)) if u.exists() => {
                    synth_registry::load_tiered(&dir, u, strict)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Dir(dir), _) => synth_registry::LoadResult {
                    registry: synth_registry::load_dir(&dir)
                        .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?,
                    warnings: Vec::new(),
                },
                (Tier1Source::Embedded, Some(u)) if u.exists() => {
                    synth_registry::load_user_overlay(
                        synth_registry::embedded_registry().clone(),
                        u,
                        strict,
                    )
                    .map_err(|e| anyhow::anyhow!("registry load failed: {e}"))?
                }
                (Tier1Source::Embedded, _) => synth_registry::LoadResult {
                    registry: synth_registry::embedded_registry().clone(),
                    warnings: Vec::new(),
                },
            };
            match cmd {
                RegistryCommand::List => {
                    emit_registry_warnings(&res.warnings);
                    for id in res.registry.ids() {
                        println!("{id}");
                    }
                }
                RegistryCommand::Doctor => {
                    let mut problems = 0;
                    for w in &res.warnings {
                        match w {
                            synth_registry::LoadWarning::Shadow { id, user_path } => println!(
                                "W-SYNTH-REG-001: user part `{id}` shadows shipped (at {})",
                                user_path.display()
                            ),
                            synth_registry::LoadWarning::StaleOverlay {
                                id,
                                overlay_revision,
                                shipped_revision,
                                user_path,
                            } => println!(
                                "W-SYNTH-REG-002: ignoring stale user part `{id}` revision {overlay_revision}; shipped revision {shipped_revision} remains active (at {})",
                                user_path.display()
                            ),
                        }
                        problems += 1;
                    }
                    for (_, part) in res.registry.iter() {
                        if part.is_unverified() {
                            println!(
                                "W-SYNTH-PART-UNVERIFIED: part `{}` has no reviewer",
                                part.id
                            );
                            problems += 1;
                        }
                    }
                    if problems == 0 {
                        println!("ok: no shadowed or unverified parts");
                    }
                }
                _ => unreachable!(),
            }
            Ok(EXIT_SUCCESS)
        }
    }
}

/// Handler for `synth part import lcsc` (Phase 15, R15.4).
fn home_dir() -> anyhow::Result<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .ok_or_else(|| anyhow::anyhow!("HOME is not set; cannot locate the agent directory"))
}

fn init_agents(client: agent_assets::Client) -> anyhow::Result<u8> {
    let written = agent_assets::install(client, &home_dir()?).map_err(anyhow::Error::msg)?;
    if written.is_empty() {
        println!("Synth agent assets are already current.");
    } else {
        for path in written {
            println!("wrote {}", path.display());
        }
    }
    Ok(EXIT_SUCCESS)
}

fn uninstall_agents(client: agent_assets::Client) -> anyhow::Result<u8> {
    let removed = agent_assets::uninstall(client, &home_dir()?).map_err(anyhow::Error::msg)?;
    for path in removed {
        println!("removed {}", path.display());
    }
    Ok(EXIT_SUCCESS)
}

fn agent_status(client: Option<agent_assets::Client>, json: bool) -> anyhow::Result<u8> {
    let home = home_dir()?;
    let clients = client.map_or_else(
        || vec![agent_assets::Client::Claude, agent_assets::Client::Codex],
        |client| vec![client],
    );
    let mut rows = Vec::new();
    for client in clients {
        for (path, state) in agent_assets::status(client, &home) {
            rows.push((path, state));
        }
    }
    if json {
        let report: Vec<_> = rows
            .iter()
            .map(|(path, state)| {
                serde_json::json!({
                    "path": path.display().to_string(),
                    "state": match state {
                        agent_assets::State::Missing => "missing",
                        agent_assets::State::Current => "current",
                        agent_assets::State::Modified => "modified",
                    }
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        for (path, state) in &rows {
            println!(
                "{:<9} {}",
                match state {
                    agent_assets::State::Missing => "missing",
                    agent_assets::State::Current => "current",
                    agent_assets::State::Modified => "modified",
                },
                path.display()
            );
        }
    }
    Ok(
        if rows
            .iter()
            .all(|(_, state)| *state == agent_assets::State::Current)
        {
            EXIT_SUCCESS
        } else {
            EXIT_INCOMPLETE
        },
    )
}

fn part_cmd(
    cmd: PartCommand,
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
) -> anyhow::Result<u8> {
    match cmd {
        PartCommand::ImportLcsc {
            code,
            from_file,
            footprint_dir,
        } => import_lcsc(
            &code,
            from_file.as_deref(),
            user_registry,
            footprint_dir.as_deref(),
        ),
        PartCommand::ImportKicad {
            lib_id,
            id,
            footprint,
            batch,
            limit,
        } => match batch {
            Some(file) => import_kicad_batch(&file, limit, user_registry),
            None => import_kicad(&lib_id, id.as_deref(), footprint.as_deref(), user_registry),
        },
        PartCommand::ImportZip { zip_path, id } => {
            import_kicad_zip(&zip_path, id.as_deref(), user_registry)
        }
        PartCommand::ResolveFootprint { apply, part_id } => {
            part_resolve_footprint(registry_dir, user_registry, apply, part_id.as_deref())
        }
        PartCommand::Stub {
            id,
            pins,
            user_registry,
        } => part_stub(&id, pins, user_registry.as_deref()),
        PartCommand::Search {
            query,
            kind,
            web,
            limit,
            json,
        } => part_search(
            &query.join(" "),
            kind.as_deref(),
            web,
            limit,
            json,
            registry_dir,
            user_registry,
        ),
    }
}

/// `synth part search`: ranked keyword search over the merged
/// registries, optionally merged with live JLCPCB/LCSC + pcbparts
/// candidates. Never fails on an unreachable web source — it warns
/// and prints what answered.
#[allow(clippy::too_many_arguments)]
fn part_search(
    query: &str,
    kind: Option<&str>,
    web: bool,
    limit: usize,
    json: bool,
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
) -> anyhow::Result<u8> {
    let limit = limit.clamp(1, 100);
    let registry = load_registry_strict(registry_dir, user_registry, false)?;
    let local: Vec<serde_json::Value> =
        synth_registry::search_parts(&registry, query, kind.unwrap_or(""))
            .into_iter()
            .take(limit)
            .map(|part| {
                serde_json::json!({
                    "id": part.id.as_str(),
                    "kind": part.kind,
                    "description": part.description,
                    "mpn": part.mpn,
                    "lcsc_pn": part.lcsc_pn,
                    "kicad_symbol": part.kicad_symbol,
                    "kicad_footprint": part.kicad_footprint,
                    "pin_count": part.pins.len(),
                })
            })
            .collect();

    let mut web_parts: Vec<synth_supply::PartCandidate> = Vec::new();
    let mut errors = serde_json::Map::new();
    // An empty query lists local parts by kind; it must not reach the
    // web sources — pcbparts answers an empty `jlc_search` with an
    // arbitrary first page of its catalogue (resistors), which would
    // print as if it matched the requested kind.
    if web && query.trim().is_empty() {
        warn!("--web needs a search query; skipping web sources");
    }
    if web && !query.trim().is_empty() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (direct, pcbparts) = runtime.block_on(async {
            let direct = synth_supply::LcscDistributor::new();
            let pcb = synth_supply::PcbpartsClient::from_env();
            let pcb_fut = async {
                if synth_supply::pcbparts::env_disabled() {
                    Err(synth_supply::SupplyError::ProviderUnavailable {
                        distributor: "pcbparts".to_string(),
                        reason: "disabled via SYNTH_PCBPARTS_DISABLED".to_string(),
                    })
                } else {
                    pcb.search_jlc(query, limit).await
                }
            };
            tokio::join!(direct.search(query, limit), pcb_fut)
        });
        match direct {
            Ok(parts) => web_parts.extend(parts),
            Err(e) => {
                warn!("jlcpcb direct search failed: {e}");
                errors.insert(
                    "jlcpcb_direct".to_string(),
                    serde_json::json!(e.to_string()),
                );
            }
        }
        match pcbparts {
            Ok(parts) => {
                // Dedupe against the direct hits by LCSC number or
                // MPN, the same merge the MCP web search performs.
                for part in parts {
                    let by_lcsc = part.lcsc_pn.as_ref().is_some_and(|code| {
                        web_parts.iter().any(|seen| {
                            seen.lcsc_pn
                                .as_deref()
                                .is_some_and(|c| c.eq_ignore_ascii_case(code))
                        })
                    });
                    let by_mpn = part.mpn.as_ref().is_some_and(|mpn| {
                        web_parts.iter().any(|seen| {
                            seen.mpn
                                .as_deref()
                                .is_some_and(|m| m.trim().eq_ignore_ascii_case(mpn.trim()))
                        })
                    });
                    let known = by_lcsc || by_mpn;
                    if !known {
                        web_parts.push(part);
                    }
                }
            }
            Err(e) => {
                warn!("pcbparts search failed: {e}");
                errors.insert("pcbparts".to_string(), serde_json::json!(e.to_string()));
            }
        }
        web_parts.truncate(limit);
    }

    if json {
        let mut doc = serde_json::json!({
            "query": query,
            "local_parts": local,
            "web_parts": web_parts,
        });
        if !errors.is_empty() {
            doc["errors"] = serde_json::Value::Object(errors);
        }
        println!(
            "{}",
            serde_json::to_string_pretty(&doc).expect("search result serializes")
        );
        return Ok(0);
    }

    if local.is_empty() && web_parts.is_empty() {
        println!("no parts matched '{query}'");
        return Ok(0);
    }
    for part in &local {
        let text = |key: &str| part[key].as_str().unwrap_or("-");
        println!(
            "{}  {}  mpn={}  lcsc={}  {}",
            text("id"),
            text("kind"),
            text("mpn"),
            text("lcsc_pn"),
            text("description")
        );
    }
    for part in &web_parts {
        let price = part
            .unit_price_usd
            .map_or_else(|| "-".to_string(), |p| format!("${p:.4}"));
        let stock = part
            .stock_qty
            .map_or_else(|| "-".to_string(), |q| q.to_string());
        println!(
            "{}  {}  {}  stock={stock}  {price}  {}",
            part.lcsc_pn.as_deref().unwrap_or("-"),
            part.mpn.as_deref().unwrap_or("-"),
            part.package.as_deref().unwrap_or("-"),
            part.library_type.as_deref().unwrap_or("-"),
        );
    }
    Ok(0)
}

/// R15.10: generate or verify a SHA256 manifest of the Tier-1 registry.
/// Format: one `<sha256>  <relative-path>` line per file (sha256sum
/// compatible), sorted by path for determinism. The release pipeline
/// signs this file; CI verifies the tree against it.
fn registry_manifest(
    tier1: &Path,
    output: Option<&Path>,
    verify: Option<&Path>,
) -> anyhow::Result<u8> {
    use sha2::{Digest, Sha256};
    use std::io::Write as IoWrite;

    if !tier1.is_dir() {
        anyhow::bail!("Tier-1 registry directory not found: {}", tier1.display());
    }

    // Collect + hash every file under the Tier-1 tree, sorted by
    // relative path so the manifest is byte-stable across runs.
    let mut entries: Vec<(String, [u8; 32])> = Vec::new();
    let mut stack = vec![tier1.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let mut children: Vec<_> = std::fs::read_dir(&dir)?
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(|e| e.path())
            .collect();
        children.sort();
        for path in children {
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                let rel = path
                    .strip_prefix(tier1)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .to_string();
                let bytes = std::fs::read(&path)?;
                entries.push((rel, Sha256::digest(&bytes).into()));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let render = |entries: &[(String, [u8; 32])]| -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        for (rel, hash) in entries {
            for b in hash {
                let _ = write!(out, "{b:02x}");
            }
            let _ = writeln!(out, "  {rel}");
        }
        out
    };

    if let Some(manifest_path) = verify {
        let expected = std::fs::read_to_string(manifest_path).map_err(|e| {
            anyhow::anyhow!("cannot read manifest {}: {e}", manifest_path.display())
        })?;
        let actual = render(&entries);
        if expected == actual {
            println!(
                "manifest OK: {} files match {}",
                entries.len(),
                manifest_path.display()
            );
            Ok(EXIT_SUCCESS)
        } else {
            let expected_lines: std::collections::BTreeSet<&str> = expected.lines().collect();
            let actual_lines: std::collections::BTreeSet<&str> = actual.lines().collect();
            for line in expected_lines.symmetric_difference(&actual_lines) {
                warn!("manifest mismatch: {line}");
            }
            anyhow::bail!(
                "Tier-1 registry does not match manifest {}",
                manifest_path.display()
            );
        }
    } else {
        let text = render(&entries);
        if let Some(path) = output {
            std::fs::write(path, &text)?;
            println!("wrote {} ({} files)", path.display(), entries.len());
        } else {
            let mut stdout = std::io::stdout();
            stdout.write_all(text.as_bytes())?;
        }
        Ok(EXIT_SUCCESS)
    }
}

/// R15.3 trust boundary: part ids on `board` that carry `[provenance]`
/// but have no `reviewed_by` reviewer (`W-SYNTH-PART-UNVERIFIED`). Legacy
/// seed parts without a `[provenance]` section are trusted and excluded.
fn parts_unverified(board: &synth_ir::Board) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut unverified = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !seen.insert(part.id.as_str().to_string()) {
            continue;
        }
        if part.is_unverified() {
            unverified.push(part.id.as_str().to_string());
        }
    }
    unverified
}

/// R15.8 step 1: write a `create_part_stub` skeleton into the Tier-2
/// registry so agents can start from a valid TOML file instead of
/// hallucinating pinouts.
fn part_stub(id: &str, pins: usize, user_registry: Option<&Path>) -> anyhow::Result<u8> {
    if id.is_empty() {
        error!("part id must not be empty");
        return Ok(1);
    }
    if pins == 0 {
        error!("--pins must be at least 1");
        return Ok(1);
    }
    let dir = user_registry
        .map(Path::to_path_buf)
        .or_else(synth_registry::user_registry_dir)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Tier-2 registry: pass --user-registry or set SYNTH_USER_REGISTRY_DIR"
            )
        })?;
    std::fs::create_dir_all(&dir)?;
    let pin_names: Vec<String> = (1..=pins).map(|n| n.to_string()).collect();
    let toml_str = synth_registry::create_part_stub(id, &pin_names);
    let path = dir.join(format!("{id}.synth.toml"));
    std::fs::write(&path, toml_str)?;
    println!("wrote {}", path.display());
    println!(
        "next: fill in the real pinout from the datasheet, then set \
         [provenance].reviewed_by to clear W-SYNTH-PART-UNVERIFIED"
    );
    Ok(0)
}

fn import_lcsc(
    code: &str,
    from_file: Option<&Path>,
    user_registry: Option<&Path>,
    footprint_dir: Option<&Path>,
) -> anyhow::Result<u8> {
    // 1. Resolve the Tier-2 (per-user) registry directory.
    let user_dir = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Tier-2 user registry configured; pass --user-registry or set SYNTH_USER_REGISTRY_DIR"
            )
        })?;
    std::fs::create_dir_all(&user_dir)
        .map_err(|e| anyhow::anyhow!("could not create {}: {e}", user_dir.display()))?;

    // 2. Acquire the footprint CAD: a cached document, or a live fetch of
    //    LCSC's `pcbSvg` for this part.
    let raw = match from_file {
        Some(path) => std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?,
        None => fetch_lcsc_footprint_svg(code)?,
    };

    // 3. Parse + convert the CAD geometry into a KiCad footprint.
    //
    //    A document with no pads is a hard error, never an empty footprint:
    //    a pad-less `.kicad_mod` satisfies the "has a real footprint" export
    //    gate while being unbuildable, which is the exact failure the old
    //    EasyEDA-shape importer had.
    let fp = synth_registry::parse_component_svg(&raw).ok_or_else(|| {
        anyhow::anyhow!(
            "no pads found in the CAD document for {code}. Expected an LCSC component \
             footprint SVG (elements with c_partid=\"part_pad\"). If this came from \
             --from-file, check that the file is the `pcbSvg`, not the schematic symbol."
        )
    })?;
    let id = code.to_lowercase();
    let modl = synth_registry::svg_to_kicad_mod(&fp, &id);
    // The part's pins come from the pad designators. That is enough to
    // import the footprint and clear E-SYNTH-PIN-001, but it carries no
    // electrical types or capabilities: those come from the datasheet, and
    // the entry stays unverified until a human says so.
    let pins: Vec<String> = fp.pads.iter().map(|p| p.number.clone()).collect();

    // 4. Write the `.kicad_mod` into the user footprint directory.
    let fp_dir = footprint_dir.map_or_else(|| user_dir.join("footprints"), PathBuf::from);
    std::fs::create_dir_all(&fp_dir)
        .map_err(|e| anyhow::anyhow!("could not create {}: {e}", fp_dir.display()))?;
    let pretty = fp_dir.join(format!("{id}.pretty"));
    std::fs::create_dir_all(&pretty)
        .map_err(|e| anyhow::anyhow!("could not create {}: {e}", pretty.display()))?;
    let kmod = pretty.join(format!("{id}.kicad_mod"));
    std::fs::write(&kmod, &modl)
        .map_err(|e| anyhow::anyhow!("could not write {}: {e}", kmod.display()))?;

    // 5. Write the unverified `.synth.toml` skeleton into the user registry.
    let toml = synth_registry::easyeda::generate_part_toml(
        &id,
        code,
        "",
        "",
        &format!("https://lcsc.com/p/{code}.html"),
        &pins,
    );
    let part_path = user_dir.join(format!("{id}.synth.toml"));
    std::fs::write(&part_path, &toml)
        .map_err(|e| anyhow::anyhow!("could not write {}: {e}", part_path.display()))?;

    println!("imported {code} -> {}", part_path.display());
    println!("footprint   -> {}", kmod.display());
    if let Some(package) = &fp.package {
        println!("package     -> {package}");
    }
    println!(
        "pads ({}), canvas {:.2} x {:.2} mm",
        fp.pads.len(),
        fp.canvas_mm.0,
        fp.canvas_mm.1
    );
    println!("pad numbers: {}", pins.join(", "));
    println!(
        "next: set SYNTH_USER_FOOTPRINT_DIR={} when exporting a board using this part.",
        fp_dir.display()
    );
    println!(
        "pins were taken from the footprint's pad designators only. Fill in each \
         pin's name, electrical_type and capabilities from the datasheet, then set \
         [provenance].reviewed_by."
    );
    println!(
        "orientation is as EasyEDA draws it, which is not always the datasheet \
         orientation. CHECK PIN 1 against the datasheet before relying on this part."
    );
    println!(
        "this part is UNVERIFIED (provenance.source = imported, reviewed_by empty) until reviewed."
    );
    Ok(EXIT_SUCCESS)
}

/// Map a KiCad symbol pin electrical-type keyword to synth's `ElectricalType`
/// snake_case serialization. Unknown/unsupported types fall back to
/// `unclassified` so the skeleton still loads; the reviewer should confirm.
fn map_kicad_electrical_type(kicad: &str) -> &'static str {
    match kicad {
        "power_in" => "power_input",
        "power_out" => "power_output",
        "input" => "input",
        "output" => "output",
        "bidirectional" => "bidirectional",
        "passive" => "passive",
        "tri_state" => "three_statable",
        "open_collector" => "open_drain_low",
        "open_emitter" => "open_drain_high",
        "analog" => "analog",
        "clock" => "clock",
        "nc" | "no_connect" => "do_not_connect",
        _ => "unclassified",
    }
}

/// Infer a sensible default `kind` from the KiCad library/symbol name so the
/// generated skeleton needs less hand-editing. Conservative: anything
/// unrecognized is `ic`.
fn infer_kind(lib_id: &str) -> &'static str {
    let (lib, sym) = lib_id.split_once(':').unwrap_or((lib_id, ""));
    let lib = lib.to_lowercase();
    let sym = sym.to_lowercase();
    if lib.contains("resistor") || sym == "r" {
        "resistor"
    } else if lib.contains("capacitor") || sym == "c" {
        "capacitor"
    } else if lib.contains("inductor") || sym == "l" {
        "inductor"
    } else if lib.contains("connector")
        || lib.contains("socket")
        || sym.starts_with('j')
        || sym.starts_with('p')
        || sym.contains("conn")
    {
        "connector"
    } else if lib.contains("led") || lib.contains("diode") || sym == "d" || sym.contains("led") {
        "diode"
    } else if lib.contains("crystal") || lib.contains("oscillator") || sym.contains("xtal") {
        "crystal"
    } else {
        "ic"
    }
}

/// `synth import kicad <board> --out <dir>`.
///
/// Thin by design: registry resolution is the only thing this surface adds.
/// The whole import is `synth_kicad::import_kicad_project`, which the MCP tool
/// `synth_import_project` calls too.
fn import_kicad_board(
    board: &Path,
    schematic: Option<&Path>,
    out: &Path,
    registry: Option<&Path>,
    user_registry: Option<&Path>,
    json: bool,
) -> anyhow::Result<u8> {
    let registry = load_registry_strict(registry, user_registry, false)?;
    let user = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir);
    let report = synth_kicad::import_kicad_project(&synth_kicad::ProjectImportRequest {
        board,
        schematic,
        out_dir: out,
        registry: &registry,
        user_registry: user.as_deref(),
    })?;

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "imported {} parts ({} matched, {} generated), {} nets, {} layers -> {}",
            report.parts.len(),
            report.parts_matched,
            report.parts_generated,
            report.nets,
            report.layers,
            report.source_path
        );
        println!("report: {}", report.report_path);
        if !report.skipped.is_empty() {
            println!(
                "{} item(s) were not imported exactly; see the report.",
                report.skipped.len()
            );
        }
    }
    Ok(EXIT_SUCCESS)
}

/// `synth part import kicad <lib_id>` (Phase 15, R15.5).
fn import_kicad(
    lib_id: &str,
    id_override: Option<&str>,
    footprint: Option<&str>,
    user_registry: Option<&Path>,
) -> anyhow::Result<u8> {
    let user_dir = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Tier-2 user registry configured; pass --user-registry or set SYNTH_USER_REGISTRY_DIR"
            )
        })?;
    let pin_count = import_kicad_one(lib_id, id_override, footprint, &user_dir, false)?;
    if pin_count > 0 {
        println!(
            "this part is UNVERIFIED (provenance.source = imported, reviewed_by empty) until reviewed."
        );
    }
    Ok(EXIT_SUCCESS)
}

/// R15.12 seed growth: bulk-import every `lib_id` listed in `batch_file`
/// (one per line, `#` comments allowed) into the Tier-2 registry. Each
/// imported part lands unverified; the human review pass that sets
/// `reviewed_by` promotes it toward the Tier-1 seed target.
fn import_kicad_batch(
    batch_file: &Path,
    limit: Option<usize>,
    user_registry: Option<&Path>,
) -> anyhow::Result<u8> {
    let user_dir = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Tier-2 user registry configured; pass --user-registry or set SYNTH_USER_REGISTRY_DIR"
            )
        })?;

    let raw = std::fs::read_to_string(batch_file)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", batch_file.display()))?;
    let lib_ids: Vec<String> = raw
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    if lib_ids.is_empty() {
        anyhow::bail!("no lib_ids found in {}", batch_file.display());
    }

    let mut imported = 0usize;
    let mut failed: Vec<(String, String)> = Vec::new();
    for lib_id in &lib_ids {
        if let Some(cap) = limit
            && imported >= cap
        {
            break;
        }
        match import_kicad_one(lib_id, None, None, &user_dir, true) {
            Ok(_) => imported += 1,
            Err(e) => failed.push((lib_id.clone(), e.to_string())),
        }
    }

    println!();
    println!(
        "batch complete: {imported} imported, {} failed, from {} lib_ids",
        failed.len(),
        lib_ids.len()
    );
    for (lib_id, err) in &failed {
        println!("  FAILED {lib_id}: {err}");
    }
    if imported > 0 {
        println!(
            "all results are UNVERIFIED — run `synth registry doctor` for the review queue; \
             set reviewed_by after checking each pinout (see registry/CREDITS.md)."
        );
    }
    Ok(EXIT_SUCCESS)
}

/// Import one KiCad stock symbol into the Tier-2 registry. Returns the
/// pin count; `quiet` suppresses the per-pin listing used by batch mode.
fn import_kicad_one(
    lib_id: &str,
    id_override: Option<&str>,
    footprint: Option<&str>,
    user_dir: &Path,
    quiet: bool,
) -> anyhow::Result<usize> {
    use std::fmt::Write as _;
    std::fs::create_dir_all(user_dir)
        .map_err(|e| anyhow::anyhow!("could not create {}: {e}", user_dir.display()))?;

    // Extract the physical pin inventory from the installed KiCad symbol.
    let pins = synth_layout::kicad_lib_loader::physical_pins(lib_id).ok_or_else(|| {
        anyhow::anyhow!(
            "could not load KiCad symbol '{lib_id}'; is KiCad installed and KICAD_SYMBOL_DIR set?"
        )
    })?;
    if pins.is_empty() {
        anyhow::bail!("KiCad symbol '{lib_id}' exposes no pins");
    }

    // Derive the PartId (filename stem).
    let default_id = lib_id
        .split_once(':')
        .map_or(lib_id, |(_, s)| s)
        .to_lowercase()
        .replace([' ', '-', '.', '/'], "_");
    let part_id = id_override.unwrap_or(&default_id);

    // Emit the `.synth.toml` skeleton with pins pre-filled from KiCad.
    let kind = infer_kind(lib_id);
    let mut out = String::new();
    let _ = writeln!(out, "id = \"{part_id}\"");
    let _ = writeln!(out, "kind = \"{kind}\"");
    let _ = writeln!(
        out,
        "description = \"Imported from KiCad stock symbol {lib_id}\""
    );
    let _ = writeln!(out, "kicad_symbol = \"{lib_id}\"");
    if let Some(fp) = footprint {
        let _ = writeln!(out, "kicad_footprint = \"{fp}\"");
    }
    let _ = writeln!(out);

    // Multi-unit symbols (dual op-amps, quad gates, dual flip-flops, ...)
    // repeat the same KiCad pin name once per unit (every gate has an
    // "A"/"~{Q}"/...); Synth requires pin names unique per part, so
    // disambiguate any name shared by more than one physical pin number by
    // suffixing the pin number. Pins with a name already unique are left
    // untouched so the common single-unit case still gets clean names.
    let mut name_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for pin in &pins {
        if !pin.name.is_empty() {
            *name_counts.entry(pin.name.as_str()).or_insert(0) += 1;
        }
    }

    for pin in &pins {
        let name = if pin.name.is_empty() {
            pin.number.clone()
        } else if name_counts.get(pin.name.as_str()).copied().unwrap_or(0) > 1 {
            format!("{}_{}", pin.name, pin.number)
        } else {
            pin.name.clone()
        };
        let et = map_kicad_electrical_type(&pin.electrical_type);
        let _ = writeln!(out, "[[pins]]");
        let _ = writeln!(out, "name = \"{name}\"");
        let _ = writeln!(out, "number = \"{}\"", pin.number);
        let _ = writeln!(
            out,
            "electrical_type = \"{et}\"  # carried from KiCad; confirm from datasheet"
        );
        let _ = writeln!(out, "required = false");
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "  # NOTE: capabilities default to empty; complete them from the"
    );
    let _ = writeln!(
        out,
        "  # datasheet before fabrication. Run `synth registry doctor` to re-check"
    );
    let _ = writeln!(
        out,
        "  # the pinout against the KiCad library via kicad_pin_check."
    );
    let _ = writeln!(
        out,
        "  # Pin names shared across multiple units (e.g. dual/quad gates) were"
    );
    let _ = writeln!(
        out,
        "  # suffixed with their pin number to stay unique; rename them to match"
    );
    let _ = writeln!(out, "  # the datasheet's per-unit convention if preferred.");
    let _ = writeln!(out);
    let _ = writeln!(out, "[provenance]");
    let _ = writeln!(out, "source = \"imported\"");
    let _ = writeln!(out, "generator = \"synth-part-import-kicad 0.1\"");
    let _ = writeln!(out, "reviewed_by = \"\"");

    let part_path = user_dir.join(format!("{part_id}.synth.toml"));
    std::fs::write(&part_path, &out)
        .map_err(|e| anyhow::anyhow!("could not write {}: {e}", part_path.display()))?;

    if quiet {
        println!("imported {lib_id} -> {}", part_path.display());
    } else {
        println!("imported {lib_id} -> {}", part_path.display());
        println!("pins ({}):", pins.len());
        for pin in &pins {
            let et = map_kicad_electrical_type(&pin.electrical_type);
            println!("  {}  {}  ({et})", pin.number, pin.name);
        }
    }
    Ok(pins.len())
}

/// Import a part from a SnapEDA/UltraLibrarian "Export to KiCad" zip
/// (or any single-part KiCad-format export zip — see
/// `PartCommand::ImportZip` for the ToS-compliance rationale: this
/// only ever reads the zip already on disk, never contacts either
/// vendor's site).
fn import_kicad_zip(
    zip_path: &Path,
    id_override: Option<&str>,
    user_registry: Option<&Path>,
) -> anyhow::Result<u8> {
    use std::fmt::Write as _;

    let user_dir = user_registry
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no Tier-2 user registry configured; pass --user-registry or set SYNTH_USER_REGISTRY_DIR"
            )
        })?;
    std::fs::create_dir_all(&user_dir)
        .map_err(|e| anyhow::anyhow!("could not create {}: {e}", user_dir.display()))?;

    let bytes = std::fs::read(zip_path)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", zip_path.display()))?;
    let import =
        synth_layout::kicad_zip::parse_kicad_zip(&bytes).map_err(|e| anyhow::anyhow!("{e}"))?;

    let default_id = import
        .symbol_name
        .to_lowercase()
        .replace([' ', '-', '.', '/'], "_");
    let part_id = id_override.unwrap_or(&default_id);
    let kind = infer_kind(&import.symbol_name);

    let mut out = String::new();
    let _ = writeln!(out, "id = \"{part_id}\"");
    let _ = writeln!(out, "kind = \"{kind}\"");
    let _ = writeln!(
        out,
        "description = \"Imported from a KiCad-format export zip ({})\"",
        zip_path.display()
    );

    // Copy the footprint into the Tier-2 user footprint directory
    // under the same `<lib>.pretty/<lib>.kicad_mod` naming convention
    // `synth part import lcsc` uses, so `SYNTH_USER_FOOTPRINT_DIR`
    // resolves it identically at export time.
    let mut fp_dir_written: Option<PathBuf> = None;
    if let Some(fp_text) = &import.footprint_text {
        let fp_dir = user_dir.join("footprints");
        let pretty = fp_dir.join(format!("{part_id}.pretty"));
        std::fs::create_dir_all(&pretty)
            .map_err(|e| anyhow::anyhow!("could not create {}: {e}", pretty.display()))?;
        let kmod = pretty.join(format!("{part_id}.kicad_mod"));
        std::fs::write(&kmod, fp_text)
            .map_err(|e| anyhow::anyhow!("could not write {}: {e}", kmod.display()))?;
        let _ = writeln!(out, "kicad_footprint = \"{part_id}:{part_id}\"");
        fp_dir_written = Some(fp_dir);
    }
    let _ = writeln!(out);

    // Multi-unit symbols repeat pin names across units; disambiguate
    // the same way `import-kicad` does.
    let mut name_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for pin in &import.pins {
        if !pin.name.is_empty() {
            *name_counts.entry(pin.name.as_str()).or_insert(0) += 1;
        }
    }
    for pin in &import.pins {
        let name = if pin.name.is_empty() {
            pin.number.clone()
        } else if name_counts.get(pin.name.as_str()).copied().unwrap_or(0) > 1 {
            format!("{}_{}", pin.name, pin.number)
        } else {
            pin.name.clone()
        };
        let et = map_kicad_electrical_type(&pin.electrical_type);
        let _ = writeln!(out, "[[pins]]");
        let _ = writeln!(out, "name = \"{name}\"");
        let _ = writeln!(out, "number = \"{}\"", pin.number);
        let _ = writeln!(
            out,
            "electrical_type = \"{et}\"  # carried from KiCad; confirm from datasheet"
        );
        let _ = writeln!(out, "required = false");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "[provenance]");
    let _ = writeln!(out, "source = \"imported\"");
    let _ = writeln!(out, "generator = \"synth-part-import-zip 0.1\"");
    let _ = writeln!(out, "reviewed_by = \"\"");

    let part_path = user_dir.join(format!("{part_id}.synth.toml"));
    std::fs::write(&part_path, &out)
        .map_err(|e| anyhow::anyhow!("could not write {}: {e}", part_path.display()))?;

    println!("imported {} -> {}", import.symbol_name, part_path.display());
    println!("pins ({}):", import.pins.len());
    for pin in &import.pins {
        let et = map_kicad_electrical_type(&pin.electrical_type);
        println!("  {}  {}  ({et})", pin.number, pin.name);
    }
    if let Some(fp_dir) = fp_dir_written {
        println!(
            "footprint   -> {}",
            fp_dir
                .join(format!("{part_id}.pretty/{part_id}.kicad_mod"))
                .display()
        );
        println!(
            "next: set SYNTH_USER_FOOTPRINT_DIR={} when exporting a board using this part.",
            fp_dir.display()
        );
    } else {
        println!(
            "warning: zip had no .kicad_mod footprint; export will fall back to a synthesized bounding-box footprint until one is added."
        );
    }
    println!(
        "pins were taken from the footprint's pad designators only. Fill in each \
         pin's name, electrical_type and capabilities from the datasheet, then set \
         [provenance].reviewed_by."
    );
    println!(
        "this part is UNVERIFIED (provenance.source = imported, reviewed_by empty) until reviewed."
    );
    Ok(EXIT_SUCCESS)
}

/// Fetch a part's **footprint** CAD from LCSC's public product API.
///
/// Two steps, both on LCSC/JLCPCB-operated hosts:
///
/// 1. `wmsc.lcsc.com/ftps/wm/product/detail` returns the part's metadata,
///    including `edaSvgInfo.pcbSvg` — the URL of the component footprint SVG.
/// 2. That SVG is fetched and returned verbatim.
///
/// # Why not EasyEDA's component JSON
///
/// `easyeda.com/api/products/{code}/components` looks like the obvious source
/// and is what the previous importer used. It is the wrong document: it
/// carries the part's **schematic symbol**, not its footprint. For an
/// aQFN-73 that is two columns of 37 pins — and because the primitives now
/// arrive as compact tilde-delimited strings rather than objects, the old
/// parser matched none of them and emitted a `.kicad_mod` with **zero pads**,
/// silently. The symbol carries no pad geometry at all, so no amount of
/// fixing that parser would have turned it into a footprint.
///
/// The `pcbSvg` is the real land pattern and labels every pad
/// (`c_partid="part_pad" … number=… c_width=… c_height=…`), so
/// [`synth_registry::parse_component_svg`] needs no format archaeology.
///
/// The raw document is handed back for immediate conversion and is never
/// written to disk (see `registry/CREDITS.md`).
fn fetch_lcsc_footprint_svg(code: &str) -> anyhow::Result<String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| anyhow::anyhow!("could not start tokio runtime: {e}"))?;
    rt.block_on(async {
        // A browser UA: the product API sits behind a CDN that rejects
        // unrecognised agents before returning JSON, which is why the old
        // fetch failed with a *parse* error rather than an HTTP error.
        let client = reqwest::Client::builder()
            .user_agent(concat!(
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 ",
                "(KHTML, like Gecko) Chrome/120.0 Safari/537.36"
            ))
            .build()
            .map_err(|e| anyhow::anyhow!("could not build http client: {e}"))?;

        let detail_url = format!("https://wmsc.lcsc.com/ftps/wm/product/detail?productCode={code}");
        let detail: serde_json::Value = client
            .get(&detail_url)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("fetch {detail_url} failed: {e}"))?
            .json()
            .await
            .map_err(|e| anyhow::anyhow!("{detail_url} did not return JSON: {e}"))?;

        let pcb_svg = detail
            .pointer("/result/edaSvgInfo/pcbSvg")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "LCSC has no EDA footprint published for {code}. The part may be \\
                     assembly-only, have no CAD model, or the code may be wrong. \\
                     Check https://www.lcsc.com/product-detail/{code}"
                )
            })?;
        let url = if pcb_svg.starts_with("//") {
            format!("https:{pcb_svg}")
        } else {
            pcb_svg.to_string()
        };
        client
            .get(&url)
            .send()
            .await
            .map_err(|e| anyhow::anyhow!("fetch {url} failed: {e}"))?
            .text()
            .await
            .map_err(|e| anyhow::anyhow!("reading {url} failed: {e}"))
    })
}

/// `synth requirements`: judge a design against its `requirements` block.
fn requirements(
    input: &Path,
    registry_dir: Option<&Path>,
    exported: Option<&Path>,
    json: bool,
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    let mut diagnostics = parse.diagnostics;
    let mut board = None;
    if let Some(ast) = parse.ast.as_ref() {
        let import_root = input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        diagnostics.extend(resolved.diagnostics);
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        diagnostics.extend(lowered.diagnostics);
        board = lowered.board;
    }
    let exported = match exported {
        Some(path) => {
            let text = std::fs::read_to_string(path)
                .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?;
            let (w, h) = synth_kicad::board_extent_mm(&text).ok_or_else(|| {
                anyhow::anyhow!("{} has no closed Edge.Cuts outline", path.display())
            })?;
            Some((
                synth_ir::Length(synth_geometry::mm_to_nm(w)),
                synth_ir::Length(synth_geometry::mm_to_nm(h)),
            ))
        }
        None => None,
    };
    // Other errors do not hide the report: a brief is judged on any board
    // that lowers, and those errors travel with it.
    let Some(board) = board else {
        if json {
            let out = serde_json::json!({
                "schema_version": synth_validate::requirements::REPORT_SCHEMA,
                "status": "does_not_lower",
                "diagnostics": diagnostics,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            eprintln!("{} does not lower; fix these first:", input.display());
            for d in diagnostics.iter().filter(|d| d.severity.is_blocking()) {
                eprintln!("  {} {}", d.code, d.title);
            }
        }
        return Ok(1);
    };
    let (mut report, findings) = synth_validate::requirements::assess(&board, &file, exported);
    synth_validate::requirements::bind_source(&mut report, &source);
    diagnostics.extend(findings);
    if json {
        let mut out = serde_json::to_value(&report)?;
        out["status"] = serde_json::json!("ok");
        out["diagnostics"] = serde_json::to_value(&diagnostics)?;
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if !report.stated {
        println!("no requirements block: the board states nothing to be held to");
    } else {
        println!(
            "requirements: {} met, {} violated, {} unverified",
            report.met, report.violated, report.unverified
        );
        for line in &report.lines {
            let status = match line.status {
                synth_validate::requirements::Status::Met => "MET",
                synth_validate::requirements::Status::Violated => "VIOLATED",
                synth_validate::requirements::Status::Unverified => "UNVERIFIED",
            };
            let assumed = if line.assumed { " (assumed)" } else { "" };
            println!("  {status:<10} {}{assumed}", line.requirement);
            for evidence in &line.evidence {
                println!("             {evidence}");
            }
        }
        if report.complete {
            println!("brief: complete");
        } else {
            let mut gaps = Vec::new();
            if !report.missing.is_empty() {
                gaps.push(format!("missing {}", report.missing.join(", ")));
            }
            if !report.assumed.is_empty() {
                gaps.push(format!("to confirm: {}", report.assumed.join(", ")));
            }
            println!("brief: incomplete ({})", gaps.join("; "));
        }
    }
    Ok(u8::from(
        report.violated > 0
            || report.system.iter().any(|r| r.status != "satisfied")
            || diagnostics.iter().any(|d| d.severity.is_blocking()),
    ))
}

fn read_source(input: &Path) -> anyhow::Result<(String, String)> {
    let source = std::fs::read_to_string(input)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", input.display()))?;
    let file = input.to_string_lossy().into_owned();
    Ok((source, file))
}

/// Aesthetic-schematic ERC thresholds for a design (Phase E): the
/// `[schematic]` section of `<design>.synth.erc.toml` when it exists
/// and parses, else the built-in defaults. A malformed sidecar is
/// reported but never blocks — the defaults are always safe.
///
/// The schematic layout sidecar for `design`.
///
/// `synth layout` reports the *sheet*, so this is the schematic sidecar
/// (sheet millimetres). The PCB placement sidecar is a different file and is
/// not consulted here.
fn sidecar_path_for(design: &Path) -> Option<PathBuf> {
    synth_layout::schematic_sidecar_path(design)
}

fn schem_erc_config_for(design: &Path) -> synth_kicad::SchemErcConfig {
    let settings = match synth_validate::ErcConfig::load_for_design(design) {
        Ok(Some(config)) => config.schematic,
        Ok(None) => synth_validate::config::SchematicSettings::default(),
        Err(e) => {
            warn!(
                "ignoring schematic ERC config for {}: {e}",
                design.display()
            );
            synth_validate::config::SchematicSettings::default()
        }
    };
    synth_kicad::SchemErcConfig {
        max_crossings: settings.max_crossings,
        decoupling_max_mm: settings.decoupling_max_mm,
        long_net_max_mm: settings.long_net_max_mm,
        max_junction_degree: settings.max_junction_degree,
        max_net_label_len: settings.max_net_label_len,
        min_sheet_fill_ratio: settings.min_sheet_fill_ratio,
    }
}

/// Where Tier-1 (shipped) parts come from.
#[derive(Debug, Clone)]
enum Tier1Source {
    /// An on-disk `registry/parts` directory.
    Dir(PathBuf),
    /// The seed registry compiled into the binary (`build.rs`
    /// embeds every `registry/parts/**/*.synth.toml`).
    Embedded,
}

/// Resolve the Tier-1 registry: explicit `--registry` flag, then
/// `SYNTH_REGISTRY`, then `registry/parts` in the working directory
/// or any ancestor (git-style), then the XDG *installed* seed
/// (`synth registry install` materializes it under
/// `$XDG_DATA_HOME/synth/registry/shipped`), then the seed registry
/// compiled into the binary. An explicit flag is honoured verbatim
/// even when the directory is missing, so a typo fails loudly
/// instead of silently falling back.
fn resolve_tier1(explicit: Option<&Path>) -> Tier1Source {
    if let Some(p) = explicit {
        return Tier1Source::Dir(p.to_path_buf());
    }
    if let Ok(env) = std::env::var("SYNTH_REGISTRY")
        && !env.is_empty()
    {
        return Tier1Source::Dir(PathBuf::from(env));
    }
    if let Some(dir) = discover_registry_dir() {
        return Tier1Source::Dir(dir);
    }
    if let Some(shipped) = synth_registry::shipped_registry_dir()
        && shipped.join("parts").is_dir()
    {
        return Tier1Source::Dir(shipped.join("parts"));
    }
    Tier1Source::Embedded
}

/// Walk up from the working directory looking for
/// `registry/parts`, so commands run from a project subdirectory
/// still find the checkout's registry.
fn discover_registry_dir() -> Option<PathBuf> {
    let mut cur = std::env::current_dir().ok()?;
    loop {
        let candidate = cur.join("registry").join("parts");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if !cur.pop() {
            return None;
        }
    }
}

/// Print tiered-load warnings (e.g. `W-SYNTH-REG-001` shadowing) to
/// stderr so divergence stays visible without failing the load.
fn emit_registry_warnings(warnings: &[synth_registry::LoadWarning]) {
    for w in warnings {
        match w {
            synth_registry::LoadWarning::Shadow { id, user_path } => warn!(
                "W-SYNTH-REG-001: user part `{}` (at {}) shadows a shipped part",
                id,
                user_path.display()
            ),
            synth_registry::LoadWarning::StaleOverlay {
                id,
                overlay_revision,
                shipped_revision,
                user_path,
            } => warn!(
                "W-SYNTH-REG-002: ignoring stale user part `{id}` revision {overlay_revision}; shipped revision {shipped_revision} remains active (at {})",
                user_path.display()
            ),
        }
    }
}

/// Load a registry, automatically merging the Tier-2 (per-user) registry
/// on top of the shipped Tier-1 directory when one is present (Phase 15,
/// R15.1). Shadowing is non-fatal here; pass `strict` via
/// [`load_registry_strict`] to promote it to an error.
fn load_registry(registry_dir: Option<&Path>) -> anyhow::Result<synth_registry::Registry> {
    load_registry_strict(registry_dir, None, false)
}

/// Like [`load_registry`] but honours an explicit `--user-registry` path
/// and `--strict-registry` (shadows become load errors). A registry that
/// cannot be loaded is an error, never an empty one: a failed load used to
/// read as "no parts to check against", which turned a typo in `--registry`
/// into a clean `ok:`.
fn load_registry_strict(
    registry_dir: Option<&Path>,
    user_dir: Option<&Path>,
    strict: bool,
) -> anyhow::Result<synth_registry::Registry> {
    // A reload (including the automatic footprint repair below) may follow a
    // Tier-2 footprint edit, so no value read before it may be reused.
    synth_layout::kicad_footprint_loader::clear_cache();
    let user = user_dir
        .map(PathBuf::from)
        .or_else(synth_registry::user_registry_dir);
    if let Some(user) = &user {
        synth_layout::kicad_footprint_loader::register_user_footprint_dir(user.join("footprints"));
    }
    match resolve_tier1(registry_dir) {
        Tier1Source::Dir(dir) => {
            // Agent harnesses historically passed the flat Tier-2 directory
            // through `--registry`. Treat that shape as a user overlay over
            // the embedded seed rather than replacing the shipped registry;
            // otherwise ordinary parts such as USB-C and passives become
            // unexpected hard errors even though the agent registered only
            // the design-specific parts.
            let flat_user_registry = is_flat_user_registry(&dir);
            if flat_user_registry {
                let base = match synth_registry::load_user_overlay(
                    synth_registry::embedded_registry().clone(),
                    &dir,
                    strict,
                ) {
                    Ok(res) => {
                        emit_registry_warnings(&res.warnings);
                        res.registry
                    }
                    Err(e) => {
                        return Err(anyhow::anyhow!(
                            "could not load registry from {}: {e}",
                            dir.display()
                        ));
                    }
                };
                return match user {
                    Some(u) if u.exists() && u != dir => {
                        match synth_registry::load_user_overlay(base, &u, strict) {
                            Ok(res) => {
                                emit_registry_warnings(&res.warnings);
                                Ok(res.registry)
                            }
                            Err(e) => Err(anyhow::anyhow!(
                                "could not load user registry from {}: {e}",
                                u.display()
                            )),
                        }
                    }
                    _ => Ok(base),
                };
            }
            match user {
                Some(u) if u.exists() => match synth_registry::load_tiered(&dir, &u, strict) {
                    Ok(res) => {
                        emit_registry_warnings(&res.warnings);
                        Ok(res.registry)
                    }
                    Err(e) => {
                        info!(
                            "hint: check --registry, set SYNTH_REGISTRY, or run from a \
                             synth checkout"
                        );
                        Err(anyhow::anyhow!(
                            "could not load registry {} with user registry {}: {e}",
                            dir.display(),
                            u.display()
                        ))
                    }
                },
                _ => synth_registry::load_dir(&dir).map_err(|e| {
                    anyhow::anyhow!("could not load registry from {}: {e}", dir.display())
                }),
            }
        }
        Tier1Source::Embedded => {
            debug!(
                "no registry/parts found — using the embedded seed registry \
                 (hint: pass --registry, set SYNTH_REGISTRY, or run from a synth checkout \
                 to pick up local parts)"
            );
            match user {
                Some(u) if u.exists() => {
                    match synth_registry::load_user_overlay(
                        synth_registry::embedded_registry().clone(),
                        &u,
                        strict,
                    ) {
                        Ok(res) => {
                            emit_registry_warnings(&res.warnings);
                            Ok(res.registry)
                        }
                        Err(e) => Err(anyhow::anyhow!(
                            "could not load user registry from {}: {e}",
                            u.display()
                        )),
                    }
                }
                _ => Ok(synth_registry::embedded_registry().clone()),
            }
        }
    }
}

fn is_flat_user_registry(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut has_toml = false;
    let mut has_subdirectory = false;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            has_subdirectory = true;
        } else if path.extension().is_some_and(|ext| ext == "toml") {
            has_toml = true;
        }
    }
    has_toml && !has_subdirectory
}

fn sim(
    input: &Path,
    registry_dir: Option<&Path>,
    suggest: bool,
    force: bool,
    json: bool,
    timeout_secs: Option<f64>,
) -> anyhow::Result<u8> {
    if let Some(timeout) = timeout_secs
        && (!timeout.is_finite() || timeout <= 0.0 || timeout > synth_sim::MAX_TIMEOUT_SECONDS)
    {
        let message = format!(
            "--timeout must be greater than 0 and at most {} seconds",
            synth_sim::MAX_TIMEOUT_SECONDS
        );
        if json {
            write_sim_error_message_json(&message)?;
        }
        anyhow::bail!(message);
    }
    let deadline = timeout_secs
        .map(|secs| std::time::Instant::now() + std::time::Duration::from_secs_f64(secs));
    let (source, file) = match read_source(input) {
        Ok(pair) => pair,
        Err(error) => {
            if json {
                write_sim_error_message_json(&error.to_string())?;
            }
            return Err(error);
        }
    };
    let mut all_diagnostics = Vec::new();
    let finish_error = |diagnostics: &[synth_diagnostics::Diagnostic]| -> anyhow::Result<u8> {
        if json {
            write_sim_error_json(diagnostics)?;
        }
        Ok(EXIT_VALIDATION_ERRORS)
    };
    let parse = synth_parser::parse(&source, file.clone());
    all_diagnostics.extend(parse.diagnostics.iter().cloned());
    write_sim_diagnostics(&parse.diagnostics)?;
    if parse.has_errors() {
        return finish_error(&all_diagnostics);
    }
    let Some(ast) = parse.ast else {
        return finish_error(&all_diagnostics);
    };

    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(&ast, &loader, &file);
    all_diagnostics.extend(resolved.diagnostics.iter().cloned());
    write_sim_diagnostics(&resolved.diagnostics)?;
    if resolved
        .diagnostics
        .iter()
        .any(|d| d.severity.is_blocking())
    {
        return finish_error(&all_diagnostics);
    }

    let registry = match load_registry(registry_dir) {
        Ok(registry) => registry,
        Err(e) => {
            if json {
                write_sim_error_message_json(&format!("{e}"))?;
            }
            return Err(e);
        }
    };
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    all_diagnostics.extend(lowered.diagnostics.iter().cloned());
    write_sim_diagnostics(&lowered.diagnostics)?;
    if lowered.diagnostics.iter().any(|d| d.severity.is_blocking()) {
        return finish_error(&all_diagnostics);
    }
    let Some(board) = lowered.board else {
        return finish_error(&all_diagnostics);
    };

    if suggest {
        return Ok(draft_testbench(&board, input, force));
    }

    let sidecar = synth_sim::sidecar_path(input);
    let testbench = match synth_sim::Testbench::from_path(&sidecar) {
        Ok(testbench) => testbench,
        Err(diagnostic) => {
            all_diagnostics.push(diagnostic.clone());
            write_sim_diagnostics(std::slice::from_ref(&diagnostic))?;
            return finish_error(&all_diagnostics);
        }
    };

    let mut registry_dirs = Vec::new();
    if let Tier1Source::Dir(dir) = resolve_tier1(registry_dir) {
        registry_dirs.push(dir);
    }
    if let Some(user) = synth_registry::user_registry_dir()
        && user.is_dir()
        && !registry_dirs.contains(&user)
    {
        registry_dirs.push(user);
    }

    let report = synth_sim::simulate(
        &board,
        &testbench,
        &synth_sim::SimOptions {
            design_path: Some(input.to_path_buf()),
            testbench_path: Some(sidecar.clone()),
            registry_dirs,
            deadline,
            ..synth_sim::SimOptions::default()
        },
    );

    if json {
        all_diagnostics.extend(report.diagnostics.iter().cloned());
        write_sim_json(
            report.passed(),
            &report.measures,
            &all_diagnostics,
            &report.coverage,
        )?;
    } else {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for measure in &report.measures {
            let status = match (measure.min, measure.max) {
                (None, None) => "MEASURED",
                _ if measure.passed() => "PASS",
                _ => "FAIL",
            };
            let limits = match (measure.min, measure.max) {
                (Some(min), Some(max)) => format!(" (min {min}, max {max})"),
                (Some(min), None) => format!(" (min {min})"),
                (None, Some(max)) => format!(" (max {max})"),
                (None, None) => String::new(),
            };
            writeln!(
                out,
                "{status} {} = {} {}{limits}",
                measure.name, measure.value, measure.unit
            )?;
        }
        writeln!(
            out,
            "coverage: modelled=[{}] ignored=[{}] unmodelled=[{}] measured=[{}] limits_checked={}",
            report.coverage.modelled.join(", "),
            report.coverage.ignored.join(", "),
            report.coverage.unmodelled.join(", "),
            report.coverage.measured.join(", "),
            report
                .measures
                .iter()
                .filter(|measure| measure.min.is_some() || measure.max.is_some())
                .count()
        )?;
        let blocking: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.severity.is_blocking())
            .cloned()
            .collect();
        write_sim_diagnostics(&blocking)?;
    }

    Ok(if report.passed() {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

/// One stable JSON shape for `synth sim --json`.
fn write_sim_json(
    passed: bool,
    measures: &[synth_sim::MeasureResult],
    diagnostics: &[synth_diagnostics::Diagnostic],
    coverage: &synth_sim::SimCoverage,
) -> anyhow::Result<()> {
    write_sim_payload_json(&synth_sim::report_json(
        passed,
        measures,
        diagnostics,
        coverage,
    ))
}

fn write_sim_payload_json(report: &serde_json::Value) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(report)?);
    Ok(())
}

fn write_sim_error_json(diagnostics: &[synth_diagnostics::Diagnostic]) -> anyhow::Result<()> {
    write_sim_json(false, &[], diagnostics, &synth_sim::SimCoverage::default())
}

fn write_sim_error_message_json(message: &str) -> anyhow::Result<()> {
    write_sim_payload_json(&synth_sim::error_report_json(message))
}

/// Draft the sidecar from the compiled board and write it unless an existing
/// file would be lost. All progress lines go to stderr so a caller can pipe
/// them without mixing in a future stdout report.
fn draft_testbench(board: &synth_ir::Board, input: &Path, force: bool) -> u8 {
    let suggestion = synth_sim::suggest_testbench(board);
    for reason in &suggestion.not_covered {
        eprintln!("not covered: {reason}");
    }
    for warning in &suggestion.warnings {
        eprintln!("{warning}");
    }
    let Some(toml) = suggestion.toml else {
        eprintln!(
            "no testbench shapes found in {}; nothing written",
            input.display()
        );
        return EXIT_SUCCESS;
    };

    let sidecar = synth_sim::sidecar_path(input);
    if sidecar.exists() && !force {
        eprintln!("refusing to overwrite {}; pass --force", sidecar.display());
        return EXIT_VALIDATION_ERRORS;
    }
    if let Err(error) = std::fs::write(&sidecar, toml) {
        eprintln!("error: could not write {}: {error}", sidecar.display());
        return EXIT_VALIDATION_ERRORS;
    }
    eprintln!("wrote {}", sidecar.display());
    EXIT_SUCCESS
}

/// `synth electrical-report`: the design's electrical viability report.
/// See docs/electrical-report.md.
#[allow(clippy::too_many_lines)]
fn electrical_report(
    input: &Path,
    registry_dir: Option<&Path>,
    board_path: Option<&Path>,
    simulate: bool,
    sim_timeout: Option<f64>,
    json: bool,
) -> anyhow::Result<u8> {
    if let Some(timeout) = sim_timeout
        && (!timeout.is_finite() || timeout <= 0.0 || timeout > synth_sim::MAX_TIMEOUT_SECONDS)
    {
        anyhow::bail!(
            "--sim-timeout must be greater than 0 and at most {} seconds",
            synth_sim::MAX_TIMEOUT_SECONDS
        );
    }
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    let mut diagnostics = parse.diagnostics.clone();
    let mut lowered_board = None;
    if let Some(ast) = parse.ast.as_ref() {
        let import_root = input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        diagnostics.extend(resolved.diagnostics);
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        diagnostics.extend(lowered.diagnostics);
        lowered_board = lowered.board;
    }
    let compiled = !diagnostics.iter().any(|d| d.severity.is_blocking());
    let Some(board) = lowered_board.filter(|_| compiled) else {
        // A design that does not compile cannot be judged: say so, with why.
        if json {
            let payload = serde_json::json!({
                "format": synth_electrical::FORMAT,
                "state": "not_compiled",
                "design": { "source_sha256": synth_electrical::sha256(source.as_bytes()) },
                "checks": [],
                "missing": ["the design does not compile: fix the errors in diagnostics"],
                "diagnostics": diagnostics,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
        } else {
            write_diagnostics_to_stderr(&diagnostics)?;
            println!("electrical report: not made, the design does not compile");
        }
        return Ok(EXIT_VALIDATION_ERRORS);
    };

    let erc_config = synth_validate::ErcConfig::load_for_design(input)
        .map_err(|e| anyhow::anyhow!("ERC config: {e}"))?
        .unwrap_or_default();
    let erc_sidecar = synth_validate::ErcConfig::sidecar_path_for(input);
    let erc_config_hash = std::fs::read(&erc_sidecar)
        .ok()
        .map(|bytes| synth_electrical::file_hash(&erc_sidecar, &bytes));
    let mut erc = synth_validate::run_erc_with_config(&board, &file, &erc_config);
    synth_validate::apply_waivers(&board, &file, &mut erc);

    let mut placement = std::collections::BTreeMap::new();
    let routed = match board_path {
        None => None,
        Some(path) => {
            let bytes = std::fs::read(path)
                .map_err(|error| anyhow::anyhow!("reading {}: {error}", path.display()))?;
            let (profile, _) = synth_drc::ManufacturerProfile::resolve_for_board(&board);
            let violations = synth_drc_on_routed(&board, path, &profile);
            if let Ok(pcb) = synth_drc::pcb_read::PcbBoard::parse(&String::from_utf8_lossy(&bytes))
            {
                for footprint in &pcb.footprints {
                    #[allow(clippy::cast_precision_loss)]
                    placement.insert(
                        footprint.reference.clone(),
                        (
                            footprint.at.x_nm as f64 / 1e6,
                            footprint.at.y_nm as f64 / 1e6,
                        ),
                    );
                }
            }
            Some(synth_electrical::Routed {
                board: synth_electrical::file_hash(path, &bytes),
                violations,
            })
        }
    };

    let mut registry_dirs = Vec::new();
    if let Tier1Source::Dir(dir) = resolve_tier1(registry_dir) {
        registry_dirs.push(dir);
    }
    if let Some(user) = synth_registry::user_registry_dir()
        && user.is_dir()
        && !registry_dirs.contains(&user)
    {
        registry_dirs.push(user);
    }

    let sidecar = synth_sim::sidecar_path(input);
    let simulation = match std::fs::read(&sidecar) {
        Err(_) => synth_electrical::Simulation::NoTestbench,
        Ok(bytes) => {
            let testbench = synth_electrical::file_hash(&sidecar, &bytes);
            if simulate {
                match synth_sim::Testbench::from_path(&sidecar) {
                    Err(diagnostic) => synth_electrical::Simulation::Unreadable {
                        testbench,
                        diagnostic: Box::new(diagnostic),
                    },
                    Ok(bench) => {
                        let deadline = sim_timeout.map(|secs| {
                            std::time::Instant::now() + std::time::Duration::from_secs_f64(secs)
                        });
                        let report = synth_sim::simulate(
                            &board,
                            &bench,
                            &synth_sim::SimOptions {
                                design_path: Some(input.to_path_buf()),
                                testbench_path: Some(sidecar.clone()),
                                registry_dirs: registry_dirs.clone(),
                                deadline,
                                ..synth_sim::SimOptions::default()
                            },
                        );
                        synth_electrical::Simulation::Ran { testbench, report }
                    }
                }
            } else {
                synth_electrical::Simulation::NotRun { testbench }
            }
        }
    };

    let report = synth_electrical::build(synth_electrical::Inputs {
        board: &board,
        source: &source,
        file: &file,
        diagnostics: &erc,
        simulation,
        routed,
        placement,
        registry_dirs,
        erc_config: erc_config_hash,
    });

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(&mut out)?;
    } else {
        print_electrical_report(&mut out, &report)?;
    }
    Ok(match report.state {
        synth_electrical::ReportState::Pass => EXIT_SUCCESS,
        synth_electrical::ReportState::Issues => EXIT_VALIDATION_ERRORS,
        synth_electrical::ReportState::Incomplete => EXIT_INCOMPLETE,
    })
}

/// The electrical report for a person to read.
fn print_electrical_report(
    out: &mut impl Write,
    report: &synth_electrical::Report,
) -> anyhow::Result<()> {
    let state = |s: synth_electrical::State| match s {
        synth_electrical::State::Pass => "PASS",
        synth_electrical::State::Fail => "FAIL",
        synth_electrical::State::Unknown => "UNKNOWN",
    };
    writeln!(
        out,
        "electrical report: {} ({}): {} pass, {} fail, {} unknown",
        report.design.name,
        match report.state {
            synth_electrical::ReportState::Pass => "pass",
            synth_electrical::ReportState::Issues => "issues",
            synth_electrical::ReportState::Incomplete => "incomplete",
        },
        report.counts.pass,
        report.counts.fail,
        report.counts.unknown
    )?;
    for check in &report.checks {
        let subject = check
            .subject
            .component
            .as_deref()
            .or(check.subject.net.as_deref())
            .map_or_else(String::new, |s| format!(" {s}"));
        let unit = check.unit.as_deref().unwrap_or("");
        let figures = match (check.value, check.limit, check.margin) {
            (Some(v), Some(l), Some(m)) => format!(": {v} {unit}, limit {l}, margin {m}"),
            (Some(v), _, _) => format!(": {v} {unit}"),
            _ => String::new(),
        };
        writeln!(
            out,
            "{:<7} [{}] {}{subject}{figures}",
            state(check.state),
            check.category.as_str(),
            check.title
        )?;
        writeln!(out, "        {}", check.detail)?;
        for missing in &check.missing {
            writeln!(out, "        missing: {missing}")?;
        }
    }
    let budget = &report.power_budget;
    match budget.total_w {
        Some(total) => writeln!(out, "power budget: {total} W")?,
        None => writeln!(
            out,
            "power budget: at least {} W known; {} item(s) missing",
            budget.known_w,
            budget.missing.len()
        )?,
    }
    for coverage in &report.coverage {
        writeln!(
            out,
            "not covered ({}): {}; needs {}",
            coverage.category.as_str(),
            coverage.not_supported.join(", "),
            coverage.needs.join(", ")
        )?;
    }
    writeln!(out, "evidence: {}", report.design.evidence_sha256)?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate(
    input: &Path,
    format: Format,
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
    strict_registry: bool,
    parse_only: bool,
    placement_preflight: bool,
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());

    let mut diagnostics = parse.diagnostics;
    let schematic_sidecar = sidecar_path_for(input);
    // Which limits the checks below held the board to, and where they came
    // from. `None` where no board was lowered.
    let mut limits: Option<(synth_drc::ManufacturerProfile, synth_drc::LimitsSource)> = None;

    if !parse_only && let Some(ast) = parse.ast.as_ref() {
        // Resolve imports against the input file's parent directory
        // (the sandbox root). Imports use relative paths only.
        let import_root = input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        diagnostics.extend(resolved.diagnostics);

        let registry = load_registry_strict(registry_dir, user_registry, strict_registry)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        diagnostics.extend(lowered.diagnostics);
        if let Some(board) = lowered.board.as_ref() {
            limits = Some(synth_drc::ManufacturerProfile::resolve_for_board(board));
            // Per-design ERC config (`<design>.synth.erc.toml`),
            // when present, overrides the pin-conflict table and
            // the deeper-check thresholds.
            let erc_config = synth_validate::ErcConfig::load_for_design(input)
                .map_err(|e| anyhow::anyhow!("ERC config: {e}"))?
                .unwrap_or_default();
            diagnostics.extend(synth_validate::run_erc_with_config(
                board,
                &file,
                &erc_config,
            ));
            // The placer is the only thing that knows whether the parts
            // actually pack, and it costs minutes on a dense board. It is
            // opt-in; the cheap run points at the flag instead.
            if placement_preflight {
                diagnostics.extend(synth_validate::placement_preflight(
                    board,
                    &file,
                    input,
                    &synth_validate::PreflightOptions::default(),
                ));
            } else if let Some(hint) = synth_validate::preflight_hint(board, &file) {
                diagnostics.push(hint);
            }
            // Aesthetic schematic ERC (E-SYNTH-SCHEM-*): advisory
            // warnings; never blocking. Per-sheet on §P26 split
            // boards so findings attribute to their page (and the
            // split itself clears the single-sheet overflow).
            //
            // Over the *schematic sidecar* layout, not the bare
            // auto-layout: the sheet these rules judge is the one
            // `synth render` and `synth_export` produce, and on the
            // auto-layout a tuned design reports sheet overflow and
            // low fill for a drawing that is fine.
            let global = synth_layout::layout_with_sidecar(board, schematic_sidecar.as_deref())?;
            let sheets =
                synth_layout::sheets::layout_sheets(board, global, schematic_sidecar.as_deref());
            let mut schem = synth_kicad::check_schem_erc_sheets(board, &sheets);
            synth_kicad::attach_schem_erc_locations(&mut schem, board, &file);
            diagnostics.extend(schem);
            // Recorded waivers turn an accepted warning into a `waived`
            // finding with its reason. They never suppress a blocking
            // error or a human-sign-off warning.
            synth_validate::apply_waivers(board, &file, &mut diagnostics);
        }
    }

    let has_errors = diagnostics.iter().any(|d| d.severity.is_blocking());

    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    match format {
        Format::Json => {
            let mut payload = serde_json::json!({
                "schema_version": synth_diagnostics::SCHEMA_VERSION,
                "diagnostics": diagnostics,
            });
            if let Some((profile, source)) = &limits {
                payload["limits"] = serde_json::json!({
                    "profile": profile.name,
                    "from": source,
                    "summary": source.to_string(),
                });
            }
            serde_json::to_writer_pretty(&mut out, &payload)?;
            writeln!(&mut out)?;
        }
        Format::Human => {
            // An info-only report still means the design is clean; keep the
            // `ok:` line scripts match on, then show the infos.
            if !diagnostics
                .iter()
                .any(|d| d.severity != synth_diagnostics::Severity::Info)
            {
                writeln!(&mut out, "ok: {}", input.display())?;
            }
            for d in &diagnostics {
                let where_ = d.location.as_ref().map_or_else(
                    || "?".into(),
                    |l| format!("{}:{}-{}", l.file, l.span.byte_start, l.span.byte_end),
                );
                if let Some(waiver) = &d.waived {
                    writeln!(
                        &mut out,
                        "waived: [{}] {} ({}) — {}: {}",
                        d.code, d.title, where_, waiver.target, waiver.reason
                    )?;
                } else {
                    writeln!(
                        &mut out,
                        "{}: [{}] {} ({})",
                        d.severity, d.code, d.title, where_
                    )?;
                }
            }
            if let Some((_, source)) = &limits {
                writeln!(&mut out, "limits: checked against {source}")?;
            }
        }
    }

    Ok(if has_errors {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

fn dump_ast(input: &Path, pretty: bool) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let result = synth_parser::parse(&source, file);
    write_diagnostics_to_stderr(&result.diagnostics)?;

    let has_errors = result.has_errors();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &result.ast)?;
    } else {
        serde_json::to_writer(&mut out, &result.ast)?;
    }
    writeln!(&mut out)?;

    Ok(if has_errors {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

fn assembly(
    board_path: &Path,
    placement: Option<&Path>,
    corrections: Option<&Path>,
    pretty: bool,
) -> anyhow::Result<u8> {
    let read = |path: &Path| {
        std::fs::read_to_string(path)
            .map_err(|error| anyhow::anyhow!("reading {}: {error}", path.display()))
    };
    let board = synth_drc::pcb_read::PcbBoard::parse(&read(board_path)?)
        .map_err(|error| anyhow::anyhow!("{}: {error}", board_path.display()))?;
    let rows = placement
        .map(|path| {
            synth_drc::assembly::read_placement(&read(path)?)
                .map_err(|error| anyhow::anyhow!("{}: {error}", path.display()))
        })
        .transpose()?;
    let rules: Vec<synth_kicad::PlacementCorrection> = corrections
        .map(|path| anyhow::Ok(serde_json::from_str(&read(path)?)?))
        .transpose()?
        .unwrap_or_default();
    // The rule the placement writer would pick for each part: its LCSC part
    // number first, its footprint otherwise.
    let corrections = board
        .footprints
        .iter()
        .filter_map(|footprint| {
            let lcsc = footprint.properties.get("LCSC");
            let rule = rules
                .iter()
                .find(|rule| lcsc.is_some() && rule.lcsc_part_number.as_ref() == lcsc)
                .or_else(|| {
                    rules
                        .iter()
                        .find(|rule| rule.footprint.as_deref() == Some(footprint.lib_id.as_str()))
                })?;
            Some((footprint.reference.clone(), rule.rotation_degrees))
        })
        .collect();
    let report = synth_drc::assembly::check(&board, rows.as_deref(), &corrections);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &report)?;
    } else {
        serde_json::to_writer(&mut out, &report)?;
    }
    writeln!(&mut out)?;
    Ok(if report.findings.is_empty() {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

/// The board as JSON, with each resistor's, capacitor's and inductor's
/// `value_range`: how far its value may be from its marked value, and where
/// that comes from. See docs/value-tolerance.md.
fn with_value_ranges(board: Option<&synth_ir::Board>) -> anyhow::Result<serde_json::Value> {
    let mut value = serde_json::to_value(board)?;
    if let (Some(board), Some(components)) = (
        board,
        value
            .get_mut("components")
            .and_then(serde_json::Value::as_array_mut),
    ) {
        for (json, component) in components.iter_mut().zip(&board.components) {
            if let (Some(object), Some(range)) = (
                json.as_object_mut(),
                synth_ir::tolerance::value_range(component),
            ) {
                object.insert("value_range".to_string(), serde_json::to_value(range)?);
            }
        }
    }
    Ok(value)
}

fn copper(board: &Path, pretty: bool) -> anyhow::Result<u8> {
    let text = std::fs::read_to_string(board)
        .map_err(|error| anyhow::anyhow!("reading {}: {error}", board.display()))?;
    let board = synth_drc::pcb_read::PcbBoard::parse(&text)
        .map_err(|error| anyhow::anyhow!("{}: {error}", board.display()))?;
    let circuit = synth_drc::copper::extract(&board);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &circuit)?;
    } else {
        serde_json::to_writer(&mut out, &circuit)?;
    }
    writeln!(&mut out)?;
    Ok(EXIT_SUCCESS)
}

fn dump_ir(input: &Path, registry_dir: Option<&Path>, pretty: bool) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };

    let mut has_errors = parse.has_errors();
    let board = if let Some(ast) = parse.ast.as_ref() {
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        write_diagnostics_to_stderr(&resolved.diagnostics)?;
        if resolved
            .diagnostics
            .iter()
            .any(|d| d.severity.is_blocking())
        {
            has_errors = true;
        }
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        write_diagnostics_to_stderr(&lowered.diagnostics)?;
        if lowered.has_errors() {
            has_errors = true;
        }
        lowered.board
    } else {
        None
    };

    let board = with_value_ranges(board.as_ref())?;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &board)?;
    } else {
        serde_json::to_writer(&mut out, &board)?;
    }
    writeln!(&mut out)?;

    Ok(if has_errors {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

fn dump_layout(
    input: &Path,
    registry_dir: Option<&Path>,
    pretty: bool,
    score: bool,
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };

    let mut has_errors = parse.has_errors();
    let layout_and_score = if let Some(ast) = parse.ast.as_ref() {
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        write_diagnostics_to_stderr(&resolved.diagnostics)?;
        if resolved
            .diagnostics
            .iter()
            .any(|d| d.severity.is_blocking())
        {
            has_errors = true;
        }
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        write_diagnostics_to_stderr(&lowered.diagnostics)?;
        if lowered.has_errors() {
            has_errors = true;
        }
        lowered
            .board
            .as_ref()
            .map(|board| {
                // Honour `<design>.schematic.layout.toml` like every other
                // consumer (preview, export) — `synth layout` is what an
                // agent inspects, so it must reflect persisted refinements.
                let layout =
                    synth_layout::layout_with_sidecar(board, sidecar_path_for(input).as_deref())?;
                let layout_score = score.then(|| {
                    let mut s = synth_layout::score::score(&layout, board);
                    s.aesthetic_violations = synth_kicad::check_schem_erc_with_config(
                        &layout,
                        board,
                        schem_erc_config_for(input),
                    )
                    .into_iter()
                    .map(|d| d.code)
                    .collect();
                    s
                });
                Ok::<_, synth_layout::sidecar::SidecarError>((layout, layout_score))
            })
            .transpose()?
    } else {
        None
    };

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let output = match layout_and_score {
        Some((layout, Some(layout_score))) => {
            let mut value = serde_json::to_value(&layout)?;
            if let serde_json::Value::Object(ref mut map) = value {
                map.insert("score".to_string(), serde_json::to_value(&layout_score)?);
            }
            value
        }
        Some((layout, None)) => serde_json::to_value(&layout)?,
        None => serde_json::Value::Null,
    };
    if pretty {
        serde_json::to_writer_pretty(&mut out, &output)?;
    } else {
        serde_json::to_writer(&mut out, &output)?;
    }
    writeln!(&mut out)?;

    Ok(if has_errors {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

fn dump_place(
    input: &Path,
    registry_dir: Option<&Path>,
    width: Option<f64>,
    height: Option<f64>,
    board_family: Option<&str>,
    pretty: bool,
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };

    let mut has_errors = parse.has_errors();
    let mut hard_hint_dropped = false;
    let placement = if let Some(ast) = parse.ast.as_ref() {
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        write_diagnostics_to_stderr(&resolved.diagnostics)?;
        if resolved
            .diagnostics
            .iter()
            .any(|d| d.severity.is_blocking())
        {
            has_errors = true;
        }
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        write_diagnostics_to_stderr(&lowered.diagnostics)?;
        if lowered.has_errors() {
            has_errors = true;
        }
        // Surface placement failures as structured
        // `E-SYNTH-PLACE-*` diagnostics (slice 5).
        let family_dimensions = board_family
            .map(|name| {
                synth_place::board_family::get(name)
                    .ok_or_else(|| anyhow::anyhow!("unsupported board family: {name}"))
                    .map(|profile| (profile.width_mm, profile.height_mm))
            })
            .transpose()?;
        if let Some(name) = board_family {
            let profile =
                synth_place::board_family::get(name).expect("board family was resolved above");
            let layers = lowered.board.as_ref().map_or(0, |board| board.layers);
            if !synth_place::board_family::supports_layers(profile, layers) {
                anyhow::bail!("board family {name} does not support {layers} board layers")
            }
        }
        if family_dimensions.is_some() && (width.is_some() || height.is_some()) {
            anyhow::bail!("--board-family cannot be combined with --width/--height")
        }
        if let Some(board) = lowered.board.as_ref()
            && let Some(mm) = synth_validate::placement_spacing_out_of_range(board)
        {
            anyhow::bail!(
                "placement spacing {mm} mm is outside the supported 1.0 mm to 5.0 mm range"
            );
        }
        let requested_dimensions = match (width, height, family_dimensions) {
            (Some(w), Some(h), None) => Some((w, h)),
            (None, None, family) => family,
            _ => {
                anyhow::bail!("--width and --height must be supplied together")
            }
        };
        lowered.board.as_ref().and_then(|b| {
            let result = match requested_dimensions {
                Some((w, h)) => synth_place::place_with_dimensions(b, w, h),
                // The ladder is the fallback, not the path: a board that
                // places normally returns on the first attempt and never
                // pays for the hint levels or the canvas growth.
                None => synth_place::place(b).or_else(|normal| {
                    // The same policy as the export fallback: a declared
                    // outline is kept and never grown (ADR 0001), but its
                    // hints may be relaxed. A relaxed hard hint is a
                    // broken contract, so it fails the exit code.
                    synth_place::fallback_placement(b, false)
                        .ok_or(normal)
                        .map(|legal| {
                            if let Some(warning) = legal.relaxation_warning() {
                                eprintln!("note: {warning}");
                            }
                            if let Some(diagnostic) = legal.hard_hint_diagnostic(b, &file) {
                                let _ = write_diagnostics_to_stderr(&[diagnostic]);
                                hard_hint_dropped = true;
                            }
                            legal.placement
                        })
                }),
            };
            match result {
                // Publish the external coordinate space (footprint origin),
                // not the internal courtyard centre, so `synth place` and
                // the exported PCB agree. See `synth_place::to_external`.
                Ok(p) => Some(synth_place::to_external(b, &p)),
                Err(e) => {
                    let diags = e.to_diagnostics(b, &file);
                    let _ = write_diagnostics_to_stderr(&diags);
                    has_errors = true;
                    None
                }
            }
        })
    } else {
        None
    };

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &placement)?;
    } else {
        serde_json::to_writer(&mut out, &placement)?;
    }
    writeln!(&mut out)?;

    Ok(if has_errors || hard_hint_dropped {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

/// Route a design through the external router and report the run record.
///
/// The command keeps its name and its JSON-on-stdout contract, but the
/// answer is now the run record: which engine ran, at what version, over
/// what input, and which of the four terminal states the run reached. An
/// exit code of zero means the board is independently validated, not that
/// a router exited successfully.
fn dump_route(
    input: &Path,
    registry_dir: Option<&Path>,
    engine: Option<ExternalRouter>,
    options: &RouterOptions,
    engines: Engines,
    placement_path: Option<&Path>,
    copper_out: Option<&Path>,
    pretty: bool,
) -> anyhow::Result<u8> {
    let placement = match placement_path {
        Some(path) => {
            let refuse =
                |errors: Vec<synth_kicad::model_layout::InputError>| -> anyhow::Result<u8> {
                    let report = serde_json::json!({ "routed": false, "errors": errors });
                    println!("{}", serde_json::to_string_pretty(&report)?);
                    Ok(1)
                };
            let placement = match synth_kicad::model_layout::ModelPlacement::load(path) {
                Ok(placement) => placement,
                Err(error) => return refuse(vec![error]),
            };
            let errors = placement.check(&design_refs(&lower_design(input, registry_dir)?));
            if !errors.is_empty() {
                return refuse(errors);
            }
            Some(placement)
        }
        None => None,
    };
    let (report, signal_integrity, channel_evidence) = route_design(
        input,
        registry_dir,
        engine,
        options,
        engines,
        placement.as_ref(),
    )?;
    if let Some(copper_out) = copper_out {
        let routed = report
            .artifacts
            .candidate
            .clone()
            .filter(|path| path.exists())
            .or_else(|| {
                report
                    .artifacts
                    .delivered
                    .clone()
                    .filter(|path| path.exists())
            })
            .ok_or_else(|| anyhow::anyhow!("the router left no board to read copper from"))?;
        let text = std::fs::read_to_string(&routed)?;
        let board = synth_router::pcb_read::PcbBoard::parse(&text)
            .map_err(|e| anyhow::anyhow!("the routed board does not read back: {e}"))?;
        let copper = synth_kicad::model_layout::copper_from_board(&board);
        if let Some(parent) = copper_out.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(copper_out, copper.to_toml()?)?;
        eprintln!(
            "wrote {} ({} tracks, {} vias, {} zones)",
            copper_out.display(),
            copper.tracks.len(),
            copper.vias.len(),
            copper.zones.len()
        );
    }
    print_route_report(&report);
    let si_blocking = print_signal_integrity(&signal_integrity);

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut value = serde_json::to_value(&report)?;
    value["signal_integrity"] = serde_json::json!(signal_integrity);
    attach_channel_evidence(&mut value, channel_evidence);
    if si_blocking > 0 {
        value["drc_clean"] = serde_json::json!(false);
    }
    if pretty {
        serde_json::to_writer_pretty(&mut out, &value)?;
    } else {
        serde_json::to_writer(&mut out, &value)?;
    }
    writeln!(&mut out)?;

    Ok(if report.is_fabrication_ready() && si_blocking == 0 {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

/// Print the routed signal/power-integrity findings, one per line, and return
/// the number that block a release.
fn print_signal_integrity(violations: &[synth_drc::Violation]) -> usize {
    let mut blocking = 0;
    for violation in violations {
        if violation.is_blocking() {
            blocking += 1;
            error!("{} {}", violation.code, violation.message);
        } else {
            warn!("{} {}", violation.code, violation.message);
        }
    }
    blocking
}

fn attach_channel_evidence(
    value: &mut serde_json::Value,
    evidence: Result<synth_drc::channels::ChannelReport, Vec<String>>,
) {
    match evidence {
        Ok(report) => value["channel_evidence"] = serde_json::json!(report),
        Err(errors) => value["channel_evidence_error"] = serde_json::json!(errors),
    }
}

/// Compile, place, export, and route a design through the external router.
///
/// Lowering errors that leave a component off the board. An unknown part
/// (`E-SYNTH-COMP-001`) is lowered with no part, and the export has no
/// footprint to put down for it, so the board comes out without it.
const ERRORS_THAT_DROP_PARTS: &[&str] = &["E-SYNTH-COMP-001"];

/// Stop before a board is built from a design that did not compile into it.
///
/// Routed or exported anyway, a design with an unknown part gives a board
/// short of that part, and nothing says so: ble_node without its user
/// registry lost 28 of its 39 parts, and the route failed minutes later with
/// "net RF_FEED is missing from the routed board".
///
/// A parse or import error means the source did not load whole, so any of
/// those stops the build. From lowering, only the errors that leave a part off
/// the board do: an obsolete part (`E-SYNTH-COMP-005`) is an error to fix
/// before release, but the board still has the part, so the board is built
/// and the error stays on the report.
fn refuse_compile_errors(
    doing: &str,
    loading: &[&[synth_diagnostics::Diagnostic]],
    lowering: &[synth_diagnostics::Diagnostic],
) -> anyhow::Result<()> {
    let errors: Vec<&synth_diagnostics::Diagnostic> = loading
        .iter()
        .flat_map(|stage| stage.iter())
        .filter(|d| d.severity.is_blocking())
        .chain(lowering.iter().filter(|d| {
            d.severity.is_blocking() && ERRORS_THAT_DROP_PARTS.contains(&d.code.as_str())
        }))
        .collect();
    let Some(first) = errors.first() else {
        return Ok(());
    };
    anyhow::bail!(
        "the design has {} error(s) that leave part of it off the board, the first \
         [{}] {}; not {doing} a board that would be missing it (the errors are \
         listed above; `synth validate` reports them too)",
        errors.len(),
        first.code,
        first.title
    )
}

/// Lower a design and export its un-routed board: the baseline a router
/// routes from, and the reference a finished board is judged against.
///
/// With `positions`, the parts are exported where that board has them,
/// through an imported placement sidecar the placer keeps exactly, instead
/// of where Synth's placer would put them: the baseline for judging a
/// finished board needs Synth's footprints and nets, not a layout of its own,
/// and must not fail because the placer cannot find one.
fn lower_and_export_baseline(
    input: &Path,
    registry_dir: Option<&Path>,
    positions: Option<&synth_router::pcb_read::PcbBoard>,
) -> anyhow::Result<(synth_ir::Board, synth_kicad::ExportResult)> {
    let board = lower_design(input, registry_dir)?;
    let positions = positions.map(synth_kicad::project_import::placement_sidecar_for_board);
    let result = export_baseline(input, &board, positions, None)?;
    Ok((board, result))
}

/// Parse, resolve and lower a design to its IR, writing diagnostics to
/// stderr.
fn lower_design(input: &Path, registry_dir: Option<&Path>) -> anyhow::Result<synth_ir::Board> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let import_root = input
        .parent()
        .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let ast = parse
        .ast
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("parse failed; nothing to route"))?;
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    write_diagnostics_to_stderr(&resolved.diagnostics)?;
    let registry = load_registry(registry_dir)?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    write_diagnostics_to_stderr(&lowered.diagnostics)?;
    refuse_compile_errors(
        "routing",
        &[&parse.diagnostics, &resolved.diagnostics],
        &lowered.diagnostics,
    )?;
    let board = lowered
        .board
        .ok_or_else(|| anyhow::anyhow!("lowering produced no IR; nothing to route"))?;
    if let Some(mm) = synth_validate::placement_spacing_out_of_range(&board) {
        anyhow::bail!("placement spacing {mm} mm is outside the supported 1.0 mm to 5.0 mm range");
    }
    Ok(board)
}

fn dump_routing_rules(input: &Path, registry_dir: Option<&Path>) -> anyhow::Result<u8> {
    let board = lower_design(input, registry_dir)?;
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &synth_router::RoutingRules::for_board(&board))?;
    writeln!(&mut out)?;
    Ok(EXIT_SUCCESS)
}

/// Export a lowered design to KiCad in a scratch folder, either where
/// Synth's placer puts the parts or, with `positions`, exactly there.
///
/// With `exact`, the parts are drawn exactly there: a model's finished
/// placement, which the placer must not legalise, seat or refit.
fn export_baseline(
    input: &Path,
    board: &synth_ir::Board,
    positions: Option<synth_layout::sidecar::SidecarLayout>,
    exact: Option<&synth_place::Placement>,
) -> anyhow::Result<synth_kicad::ExportResult> {
    let out_dir = std::env::temp_dir().join(format!(
        "synth-route-{}-{}",
        board.name.replace(
            |c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-',
            "_"
        ),
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&out_dir);
    // Routing produces its own copper. The imported sidecar must not switch
    // the ground planes off for a board the router is about to route from
    // the netlist.
    let mut sidecars = synth_kicad::Sidecars::resolve_baseline_for(input);
    let mut exported = std::borrow::Cow::Borrowed(board);
    if let Some(positions) = positions {
        std::fs::create_dir_all(&out_dir)?;
        let path = out_dir.join("finished.positions.placement.layout.toml");
        positions.save_to_file_sorted(&path)?;
        sidecars.placement = Some(path);
        // The finished board's own size is judged against the declared
        // outline (E-SYNTH-BOARD-006); the baseline only carries footprints
        // and nets, so it must not refuse a part the outline check would
        // not fit, such as a module whose antenna keep-out hangs off the
        // edge by design.
        exported.to_mut().outline = None;
    }
    match exact {
        Some(placement) => {
            synth_kicad::export_with_placement(&exported, &out_dir, &sidecars, placement, false)
        }
        None => synth_kicad::export_with_sidecars(&exported, &out_dir, &sidecars, false),
    }
    .map_err(|e| anyhow::anyhow!("kicad export failed: {e}"))
}

/// The references of every part on the board: the parts a layout must place.
fn design_refs(board: &synth_ir::Board) -> std::collections::BTreeSet<String> {
    board
        .components
        .iter()
        .filter(|c| c.part.is_some())
        .map(|c| c.refdes.clone())
        .collect()
}

/// `synth brief`: write the layout pack for a design.
fn write_brief(input: &Path, registry_dir: Option<&Path>, out: &Path) -> anyhow::Result<u8> {
    let board = lower_design(input, registry_dir)?;
    let pack = layout_pack::build(&board);
    let written = layout_pack::write(&pack, &input.display().to_string(), out)?;
    let missing: Vec<&str> = pack
        .parts
        .parts
        .iter()
        .filter(|p| !p.footprint_found)
        .map(|p| p.refdes.as_str())
        .collect();
    let report = serde_json::json!({
        "pack": out,
        "files": written,
        "parts": pack.parts.parts.len(),
        "nets": pack.nets.nets.len(),
        "footprints_not_found": missing,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(u8::from(!missing.is_empty()))
}

/// `synth facts`: one part, net or rule from the layout pack.
fn print_fact(
    input: &Path,
    registry_dir: Option<&Path>,
    kind: &str,
    name: &str,
) -> anyhow::Result<u8> {
    let board = lower_design(input, registry_dir)?;
    let pack = layout_pack::build(&board);
    if let Some(value) = layout_pack::fact(&pack, kind, name) {
        println!("{}", serde_json::to_string_pretty(&value)?);
        Ok(0)
    } else {
        eprintln!("no {kind} named `{name}` in this design");
        Ok(1)
    }
}

/// `synth build-board`: check a model's `placement.toml` and `copper.toml`
/// against the design, then build the board from Synth's own export at those
/// positions, with the exporter's outline and copper replaced by the model's.
/// Prints a JSON report; exit 0 when a complete, zone-filled board was
/// written, 1 when an input was refused or when the board file was written
/// but its zones could not be refilled (reported as built:false with
/// board_written:true, since KiCad would show plane pads as unrouted).
fn build_board(
    input: &Path,
    registry_dir: Option<&Path>,
    placement_path: &Path,
    copper_path: Option<&Path>,
    out: &Path,
) -> anyhow::Result<u8> {
    use synth_kicad::model_layout::{self, ModelCopper, ModelPlacement};
    let refuse = |errors: Vec<model_layout::InputError>| -> anyhow::Result<u8> {
        let report = serde_json::json!({ "built": false, "errors": errors });
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(1)
    };
    let placement = match ModelPlacement::load(placement_path) {
        Ok(placement) => placement,
        Err(error) => return refuse(vec![error]),
    };
    let copper = match copper_path.map(ModelCopper::load).transpose() {
        Ok(copper) => copper.unwrap_or_else(|| ModelCopper {
            version: model_layout::MODEL_LAYOUT_VERSION,
            ..ModelCopper::default()
        }),
        Err(error) => return refuse(vec![error]),
    };
    let board = lower_design(input, registry_dir)?;
    let errors = placement.check(&design_refs(&board));
    if !errors.is_empty() {
        return refuse(errors);
    }
    let result = export_baseline(
        input,
        &board,
        Some(placement.to_sidecar()),
        Some(&placement.to_placement(&board)),
    )?;
    let text = std::fs::read_to_string(&result.pcb_path)?;
    let net_ids = model_layout::net_ids(&text);
    let nets = net_ids.keys().cloned().collect();
    let errors = copper.check(&nets, &model_layout::copper_layers(&text));
    if !errors.is_empty() {
        return refuse(errors);
    }
    let id = |kind: &str, i: usize| model_layout::item_uuid(&board.name, kind, i);
    let mut items = model_layout::outline_items(&placement.outline_mm, id);
    items.extend(copper.to_kicad_items(&net_ids, id));
    let built = model_layout::replace_layout_items(&text, &items);
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out, &built)?;
    // A built board must open in KiCad fully connected: zones copied from
    // copper.toml are outlines only, and every pad that joins through one
    // shows as unrouted until the user presses B. Refilling here is the
    // difference between "synth says connected" and KiCad agreeing.
    let (zones_filled, zone_fill) =
        match synth_router::zone_fill::refill_zones(out, &synth_drc::kicad_cli::binary()) {
            Ok(()) => (true, "zones refilled".to_string()),
            Err(reason) => (false, reason),
        };
    let _ = std::fs::remove_dir_all(&result.out_dir);
    let pads_path = out.with_file_name("pads.json");
    let read = synth_router::pcb_read::PcbBoard::parse(&built)
        .map_err(|e| anyhow::anyhow!("the built board does not read back: {e}"))?;
    let mut pads = Vec::new();
    for footprint in &read.footprints {
        for pad in &footprint.pads {
            #[allow(clippy::cast_precision_loss)]
            let size = [pad.size_nm.0 as f64 / 1e6, pad.size_nm.1 as f64 / 1e6];
            pads.push(serde_json::json!({
                "pad": format!("{}.{}", footprint.reference, pad.number),
                "net": pad.net.and_then(|n| read.nets.get(&n)).filter(|n| !n.is_empty()),
                "at_mm": [pad.at.x_mm(), pad.at.y_mm()],
                "size_mm": size,
                "angle_deg": pad.angle_deg,
                "shape": pad.shape,
                "layers": pad.layers,
            }));
        }
    }
    std::fs::write(
        &pads_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "coordinates": layout_pack::COORDINATES,
            "pads": pads,
        }))?,
    )?;
    // `built` means KiCad-ready: the file existing is not enough when a
    // pour zone could not be refilled (KiCad then shows plane pads as
    // unrouted). A refill failure reports built:false with
    // board_written:true and exits non-zero so a script never mistakes
    // "file written" for "connected board".
    if !zones_filled {
        eprintln!("warning: {zone_fill} (the board file is written but not KiCad-connected)");
    }
    let report = serde_json::json!({
        "built": zones_filled,
        "board_written": true,
        "board": out,
        "pads": pads_path,
        "parts": placement.parts.len(),
        "tracks": copper.tracks.len(),
        "vias": copper.vias.len(),
        "zones": copper.zones.len(),
        "zones_filled": zones_filled,
        "zone_fill": zone_fill,
        "next": format!("synth drc {} --board {}", input.display(), out.display()),
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(u8::from(!zones_filled))
}

/// Compile, place, export, and route a design through the external router.
///
/// The un-routed export lands in a scratch directory rather than over the
/// operator's own output tree, so inspecting a route never disturbs a
/// previous package.
type RouteDesignOutput = (
    synth_router::RouteReport,
    Vec<synth_drc::Violation>,
    Result<synth_drc::channels::ChannelReport, Vec<String>>,
);

fn route_design(
    input: &Path,
    registry_dir: Option<&Path>,
    engine: Option<ExternalRouter>,
    options: &RouterOptions,
    engines: Engines,
    placement: Option<&synth_kicad::model_layout::ModelPlacement>,
) -> anyhow::Result<RouteDesignOutput> {
    let (lowered, result) = match placement {
        None => lower_and_export_baseline(input, registry_dir, None)?,
        Some(placement) => {
            let board = lower_design(input, registry_dir)?;
            let mut sidecar = placement.to_sidecar();
            sidecar.outline = placement
                .outline_mm
                .iter()
                .map(|[x, y]| synth_layout::sidecar::SidecarPoint { x: *x, y: *y })
                .collect();
            let exact = placement.to_placement(&board);
            let result = export_baseline(input, &board, Some(sidecar), Some(&exact))?;
            (board, result)
        }
    };
    let board = &lowered;
    let missing = synth_layout::kicad_footprint_loader::parts_without_real_footprint(board);
    if !missing.is_empty() {
        let list = missing.join(", ");
        // The guessed pads can sit closer together than the board allows, so
        // a router that keeps the rules finds no legal way to them.
        if options.synthesized_pads == SynthesizedPads::Refuse {
            anyhow::bail!(
                "[E-SYNTH-EXPORT-001] no real footprint for: {list}. Synth would route on \
                 guessed pads, which is not the manufacturer's land pattern. Install the KiCad \
                 footprint libraries or set KICAD_FOOTPRINT_DIR to their folder. Pass --force \
                 to route a preview anyway."
            );
        }
        warn!(
            "routing a preview with synthesized pads for {list}. Their pads are a guess that \
             can sit closer together than the board allows, so a router may find no legal way \
             to them."
        );
    }

    // No named router: the design selects (Tau by default, FastRoute when
    // Tau is unavailable, or KiCadRoutingTools
    // for an escape request). A placement
    // author's board keeps its FirstRouted portfolio either way.
    let engine = engine.unwrap_or_else(|| {
        let mut tools = synth_router::ToolPaths::from_env();
        apply_tool_flags(&mut tools, options);
        let (recommended, reason) = recommended_external(board, &tools);
        if recommended != ExternalRouter::Fastroute {
            warn!(
                "no --router named; this design selects {}: {reason}",
                recommended.as_str()
            );
        }
        recommended
    });

    // The qualification pin outranks the flag, so a recorded run names the
    // engine the corpus used.
    let pinned = pinned_engine(engine);
    let engines = if pinned == engine {
        engines
    } else {
        Engines::One
    };
    let report = route_externally(board, &result, input, pinned, options, engines, &[])?;

    // Signal/power-integrity on the delivered copper, so `synth route` and
    // `synth drc` see the same findings the export gate does instead of only
    // the geometry kicad-cli judges.
    let profile = synth_drc::ManufacturerProfile::for_board(board);
    // Signal integrity is about the copper the router produced. When a
    // candidate was rejected, `delivered` is the untouched baseline; reading
    // that would make every SI rule no-op on exactly the board under review.
    let si_board = report
        .artifacts
        .candidate
        .clone()
        .filter(|path| path.exists())
        .or_else(|| {
            report
                .artifacts
                .delivered
                .clone()
                .filter(|path| path.exists())
        })
        .unwrap_or_else(|| result.pcb_path.clone());
    let signal_integrity = synth_drc_on_routed(board, &si_board, &profile);
    let channel_evidence = match std::fs::read_to_string(&si_board) {
        Ok(text) => match synth_router::pcb_read::PcbBoard::parse(&text) {
            Ok(routed) => synth_drc::channels::report_from_kicad(board, &routed, &profile.name),
            Err(error) => Err(vec![format!("routed board could not be read: {error}")]),
        },
        Err(error) => Err(vec![format!("{}: {error}", si_board.display())]),
    };
    Ok((report, signal_integrity, channel_evidence))
}

/// Report the physical state of a design after routing it externally.
///
/// The independent checks are the same ones the export gate runs, on the
/// same board, so a clean result here means the same thing it does there.
fn dump_drc(
    input: &Path,
    registry_dir: Option<&Path>,
    engine: Option<ExternalRouter>,
    options: &RouterOptions,
    finished_board: Option<&Path>,
    pretty: bool,
) -> anyhow::Result<u8> {
    if let Some(finished_board) = finished_board {
        // A finished board is judged, not routed; the engine name only
        // labels the imported-copper report.
        return dump_finished_board(
            input,
            registry_dir,
            engine.unwrap_or(ExternalRouter::Fastroute),
            options,
            finished_board,
            pretty,
        );
    }
    let (report, signal_integrity, channel_evidence) =
        route_design(input, registry_dir, engine, options, Engines::One, None)?;
    print_route_report(&report);
    let si_blocking = print_signal_integrity(&signal_integrity);

    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut value = serde_json::to_value(&report)?;
    value["signal_integrity"] = serde_json::json!(signal_integrity);
    attach_channel_evidence(&mut value, channel_evidence);
    if si_blocking > 0 {
        value["drc_clean"] = serde_json::json!(false);
    }
    if pretty {
        serde_json::to_writer_pretty(&mut out, &value)?;
    } else {
        serde_json::to_writer(&mut out, &value)?;
    }
    writeln!(&mut out)?;

    Ok(if report.is_fabrication_ready() && si_blocking == 0 {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

/// Judge a finished board a model or a person placed and routed outside
/// Synth.
///
/// Synth exports its own un-routed board of the design as the baseline, and
/// the finished board takes the routed board's place beside that export's
/// project and rule files. It then faces exactly the checks a routed board
/// does (`route_imported`: parts, pads, nets and footprints against the
/// baseline, connectivity from copper, `kicad-cli pcb drc`), the signal
/// integrity rules, and Synth's placement rules on its placement read back
/// from the pads.
fn dump_finished_board(
    input: &Path,
    registry_dir: Option<&Path>,
    engine: ExternalRouter,
    options: &RouterOptions,
    finished_board: &Path,
    pretty: bool,
) -> anyhow::Result<u8> {
    let finished_text = std::fs::read_to_string(finished_board)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", finished_board.display()))?;
    let candidate = synth_router::pcb_read::PcbBoard::parse(&finished_text)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", finished_board.display()))?;
    let (board, result) = lower_and_export_baseline(input, registry_dir, Some(&candidate))?;
    let request = build_route_request(&board, &result, engine.into(), options, &[])?;
    request
        .preserve_baseline()
        .map_err(|f| anyhow::anyhow!(f.to_string()))?;
    std::fs::write(&result.pcb_path, &finished_text)?;
    let report = synth_router::route_imported(&request);
    print_route_report(&report);

    let profile = synth_drc::ManufacturerProfile::for_board(&board);
    let channel_evidence =
        synth_drc::channels::report_from_kicad(&board, &candidate, &profile.name);
    let signal_integrity = synth_drc_on_routed(&board, &result.pcb_path, &profile);
    let si_blocking = print_signal_integrity(&signal_integrity);

    let baseline_text = std::fs::read_to_string(request.baseline_path())?;
    let baseline = synth_router::pcb_read::PcbBoard::parse(&baseline_text)
        .map_err(|e| anyhow::anyhow!("cannot read Synth's own export: {e}"))?;
    let (placement_findings, placement_diagnostics, off_quarter) = {
        let finished = synth_router::readback::finished_placement(&board, &baseline, &candidate);
        let findings = synth_drc::finished::check_finished_placement(&board, &finished);
        let file = input.display().to_string();
        let mut diagnostics =
            synth_validate::validate_placement(&board, &finished.placement, &file);
        // Courtyard collisions are E-SYNTH-DRC-008's already; the same
        // overlap twice is noise to whoever fixes the board.
        diagnostics.retain(|d| !d.title.starts_with("Courtyard collision"));
        // A part with a mating face is meant to reach, or hang past, the
        // edge it opens through; its relation to the edge is the connector
        // rules' (E-SYNTH-DRC-011, -024, -031), with the overhang its part
        // data allows. The outline-containment check would refuse a
        // correctly seated USB receptacle.
        diagnostics.retain(|d| {
            d.code != "E-SYNTH-PLACE-002"
                || !board.components.iter().any(|c| {
                    d.title.starts_with(&format!("Component `{}`", c.refdes))
                        && c.part
                            .as_ref()
                            .and_then(|p| p.footprint_dimensions.as_ref())
                            .is_some_and(|dims| dims.mating_face.is_some())
                })
        });
        (findings, diagnostics, finished.off_quarter)
    };
    let placement_blocking = print_signal_integrity(&placement_findings);
    let diagnostic_errors = placement_diagnostics
        .iter()
        .filter(|d| d.severity == synth_diagnostics::Severity::Error)
        .count();
    write_diagnostics_to_stderr(&placement_diagnostics)?;
    for (refdes, degrees) in &off_quarter {
        info!(
            "{refdes} is turned {degrees:.1} degrees, not a quarter turn; the placement rules \
             that read orientation did not judge it"
        );
    }

    let mut value = serde_json::to_value(&report)?;
    value["signal_integrity"] = serde_json::json!(signal_integrity);
    attach_channel_evidence(&mut value, channel_evidence);
    value["placement"] = serde_json::json!(placement_findings);
    value["placement_diagnostics"] = serde_json::to_value(&placement_diagnostics)?;
    value["off_quarter_turn"] = serde_json::json!(
        off_quarter
            .iter()
            .map(|(refdes, degrees)| serde_json::json!({"refdes": refdes, "degrees": degrees}))
            .collect::<Vec<_>>()
    );
    let clean = report.is_fabrication_ready()
        && si_blocking == 0
        && placement_blocking == 0
        && diagnostic_errors == 0;
    value["drc_clean"] = serde_json::json!(clean);
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    if pretty {
        serde_json::to_writer_pretty(&mut out, &value)?;
    } else {
        serde_json::to_writer(&mut out, &value)?;
    }
    writeln!(&mut out)?;
    Ok(if clean {
        EXIT_SUCCESS
    } else {
        EXIT_VALIDATION_ERRORS
    })
}

/// Stamped into `[provenance].generator` on every auto-repaired part, so a
/// later reader can tell a machine-written footprint correction from a
/// hand-edited one.
const GENERATOR_FOOTPRINT_REPAIR: &str = "synth-part-resolve-footprint 0.1";

/// Every part on `board` whose `kicad_footprint` does not resolve, with the
/// best candidate the local KiCad libraries offer.
#[derive(Debug, Clone)]
struct FootprintGap {
    part_id: String,
    refdes: String,
    wanted: String,
    candidates: Vec<synth_layout::footprint_resolve::Candidate>,
}

/// Whether an export may write footprint corrections into the user registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FootprintRepair {
    Off,
    DryRun,
    Write,
}

/// Find, report, and where requested repair unresolvable footprint references.
///
/// Returns `Some(())` when at least one correction was written to the Tier-2
/// user registry, meaning the caller must reload the registry and re-lower.
/// Returns `None` when there was nothing to do or the repair mode forbids
/// writing.
///
/// Never touches pin numbers. See the module docs of
/// `synth_layout::footprint_resolve` for why that line is drawn there.
fn repair_unresolvable_footprints(
    board: Option<&synth_ir::Board>,
    registry: &synth_registry::Registry,
    user_registry: Option<&Path>,
    registry_dir: Option<&Path>,
    file: &str,
    repair: FootprintRepair,
) -> Option<()> {
    use synth_layout::footprint_resolve as fr;

    let board = board?;
    let index = fr::FootprintIndex::load();
    if index.is_empty() {
        return None;
    }

    let mut gaps: Vec<FootprintGap> = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let Some(wanted) = part.kicad_footprint.as_deref() else {
            continue;
        };
        if synth_layout::kicad_footprint_loader::footprint_available(wanted) {
            continue;
        }
        if gaps.iter().any(|g| g.part_id == part.id.as_str()) {
            continue;
        }
        let pins: Vec<String> = part.pins.iter().map(|p| p.number.0.clone()).collect();
        gaps.push(FootprintGap {
            part_id: part.id.as_str().to_string(),
            refdes: component.refdes.clone(),
            wanted: wanted.to_string(),
            candidates: fr::candidates(&index, wanted, &pins, 3, 0.0),
        });
    }

    if gaps.is_empty() {
        return None;
    }

    // Report every gap, whether or not it can be repaired, so the reason for
    // a `--force` export is always visible.
    for gap in &gaps {
        warn!(
            "[E-SYNTH-FP-001] part `{}` ({}) references footprint `{}`, which is not installed",
            gap.part_id, gap.refdes, gap.wanted
        );
        if gap.candidates.is_empty() {
            warn!(
                "no candidate found in {} footprint(s) under {:?}; \
                 import one (`synth part import-lcsc <C-code>`) or author it (`synth part stub`)",
                index.entries.len(),
                fr::search_roots()
            );
            continue;
        }
        for (i, c) in gap.candidates.iter().enumerate() {
            debug!("[{:.2}] {}", c.score, c.lib_id);
            debug!("       {}", c.reason);
            if i == 0 {
                break;
            }
        }
    }

    if repair == FootprintRepair::Off {
        if gaps.iter().any(|g| !g.candidates.is_empty()) {
            warn!(
                "re-run with `--repair-footprints` (add `--dry-run` to preview) to \
                 write a user-part overlay for the unambiguous gaps, or use \
                 `synth part resolve-footprint --apply`"
            );
        }
        return None;
    }

    // Repair only the unambiguous ones.
    let mut repaired = false;
    for gap in &gaps {
        let Some(best) = fr::resolve_one(&index, &gap.wanted, &[]) else {
            if gap.candidates.len() > 1 {
                warn!(
                    "part `{}` left un-repaired: the top two candidates are within \
                     {:.2} of each other, which is too close to call. Set `kicad_footprint` \
                     on the part by hand.",
                    gap.part_id,
                    fr::AUTO_APPLY_MIN_MARGIN
                );
            }
            continue;
        };
        let Some(part) = registry.lookup(&gap.part_id) else {
            continue;
        };
        let mut fixed = part.clone();
        fixed.kicad_footprint = Some(best.lib_id.clone());
        // A machine-written correction is not a reviewed one. Marking it so
        // keeps `W-SYNTH-PART-UNVERIFIED` firing, which is the last gate
        // before someone sends this to fab.
        fixed.provenance = Some(synth_registry::Provenance {
            source: synth_registry::ProvenanceSource::Generated,
            generator: Some(GENERATOR_FOOTPRINT_REPAIR.to_string()),
            ..Default::default()
        });
        if repair == FootprintRepair::DryRun {
            match user_part_overlay_path(&fixed, user_registry) {
                Ok(path) => warn!(
                    "would auto-repair: `{}` -> `{}` (would write to {})",
                    gap.wanted,
                    best.lib_id,
                    path.display()
                ),
                Err(e) => warn!(
                    "could not determine repair path for part `{}`: {e}",
                    gap.part_id
                ),
            }
            continue;
        }
        match write_user_part_overlay(&fixed, user_registry, registry_dir) {
            Ok(path) => {
                warn!(
                    "auto-repaired: `{}` -> `{}` (written to {})",
                    gap.wanted,
                    best.lib_id,
                    path.display()
                );
                repaired = true;
            }
            Err(e) => {
                warn!(
                    "could not write repair for part `{}` into the user registry: {e}",
                    gap.part_id
                );
            }
        }
    }

    let _ = file;
    repaired.then_some(())
}

/// Path of the Tier-2 overlay [`write_user_part_overlay`] would write.
fn user_part_overlay_path(
    part: &synth_registry::Part,
    user_registry: Option<&Path>,
) -> anyhow::Result<PathBuf> {
    let dir = match user_registry {
        Some(d) => PathBuf::from(d),
        None => synth_registry::user_registry_dir()
            .ok_or_else(|| anyhow::anyhow!("no user registry directory available"))?,
    };
    Ok(dir.join(format!("{}.synth.toml", sanitize_part_id(part.id.as_str()))))
}

/// Write `part` into the Tier-2 user registry as a shadowing overlay.
fn write_user_part_overlay(
    part: &synth_registry::Part,
    user_registry: Option<&Path>,
    _registry_dir: Option<&Path>,
) -> anyhow::Result<PathBuf> {
    let path = user_part_overlay_path(part, user_registry)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let text = synth_registry::part_to_toml(
        part,
        &[
            &format!("Auto-repaired by `{GENERATOR_FOOTPRINT_REPAIR}`."),
            "This file shadows the Tier-1 registry entry of the same id.",
            "`provenance.reviewed_by` is empty, so the part still reports",
            "W-SYNTH-PART-UNVERIFIED: set it once a human has checked the package.",
        ],
        synth_registry::PartTomlMode::GeneratedOverlay,
    );
    std::fs::write(&path, text)?;
    Ok(path)
}

/// A part id is a filename component; keep it to a safe subset.
fn sanitize_part_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Handler for `synth part resolve-footprint`.
///
/// The listing below is the command's result, not a log record: it is
/// written directly to stderr (stdout stays machine-readable) and is not
/// filtered, because `-q` must not hide the report the command exists to
/// print. Progress and failures inside the pipeline use `tracing` instead.
fn part_resolve_footprint(
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
    apply: bool,
    part_filter: Option<&str>,
) -> anyhow::Result<u8> {
    use synth_layout::footprint_resolve as fr;

    let registry = load_registry_strict(registry_dir, user_registry, false)?;
    let index = fr::FootprintIndex::load();
    if index.is_empty() {
        eprintln!(
            "no KiCad footprint libraries found under {:?}",
            fr::search_roots()
        );
        return Ok(1);
    }
    eprintln!(
        "indexed {} footprints from {:?}",
        index.entries.len(),
        fr::search_roots()
    );

    let mut unresolvable = 0usize;
    let mut repaired = 0usize;
    let ids: Vec<String> = registry
        .iter()
        .map(|(_, p)| p.id.as_str().to_string())
        .filter(|id| part_filter.is_none_or(|f| f == id.as_str()))
        .collect();
    for id in ids {
        let Some(part) = registry.lookup(&id) else {
            continue;
        };
        let Some(wanted) = part.kicad_footprint.as_deref() else {
            continue;
        };
        if synth_layout::kicad_footprint_loader::footprint_available(wanted) {
            continue;
        }
        unresolvable += 1;
        let pins: Vec<String> = part.pins.iter().map(|p| p.number.0.clone()).collect();
        eprintln!("\n{id}: `{wanted}` is not installed");
        let cands = fr::candidates(&index, wanted, &pins, 3, 0.0);
        if cands.is_empty() {
            eprintln!("  no candidate in the local libraries");
            continue;
        }
        for c in &cands {
            eprintln!("  [{:.2}] {}", c.score, c.lib_id);
            eprintln!("         {}", c.reason);
        }
        if !apply {
            continue;
        }
        let Some(best) = fr::resolve_one(&index, wanted, &pins) else {
            eprintln!(
                "  not auto-applied: the top two candidates are within {:.2}, too close to call",
                fr::AUTO_APPLY_MIN_MARGIN
            );
            continue;
        };
        let mut fixed = part.clone();
        fixed.kicad_footprint = Some(best.lib_id.clone());
        fixed.provenance = Some(synth_registry::Provenance {
            source: synth_registry::ProvenanceSource::Generated,
            generator: Some(GENERATOR_FOOTPRINT_REPAIR.to_string()),
            ..Default::default()
        });
        match write_user_part_overlay(&fixed, user_registry, registry_dir) {
            Ok(path) => {
                eprintln!("  applied -> {} ({})", best.lib_id, path.display());
                repaired += 1;
            }
            Err(e) => eprintln!("  could not write overlay: {e}"),
        }
    }
    eprintln!(
        "\n{unresolvable} part(s) reference a footprint that is not installed; {repaired} repaired"
    );
    Ok(u8::from(unresolvable != 0))
}

/// Delete `release.json` and `evidence.json` from `out_dir`, so a reader of the
/// directory cannot see a clean release left by an earlier run.
fn withdraw_release_record(out_dir: &Path) {
    for name in [
        release::MANIFEST_FILENAME,
        synth_mcp::evidence::EVIDENCE_FILE,
    ] {
        if let Err(e) = std::fs::remove_file(out_dir.join(name))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            warn!("could not remove stale {name}: {e}");
        }
    }
}

/// A sibling path of `path` with `suffix` appended to its last component.
/// Unlike `Path::with_extension`, this never eats a dot in a directory name:
/// the export's child folders end in `.size0-0`, which `with_extension`
/// would strip and so give every child the same temporary folder.
fn next_to(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// The file stem the exporter names its artifacts after: the sanitized board
/// name from the design source, which need not match the input's file name.
fn export_stem_for(input: &Path) -> Option<String> {
    let (source, file) = read_source(input).ok()?;
    let parsed = synth_parser::parse(&source, file);
    let ast = parsed.ast.as_ref()?;
    Some(synth_router::sanitize_stem(&ast.board.name))
}

/// Copy a directory tree (the export keeps every try's output).
fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Put a try's files in the operator's output folder and remove the try's own.
///
/// The folder may hold files that are not the export's (it may be the project
/// itself, with `--out .`), so it is written into, never removed or replaced.
/// Only the files an export itself drops when a run does not write them are
/// taken away, so an earlier run's cannot pass for this one's.
///
/// `report_to` is where the operator asked for the verification report: a
/// size run as a process of its own wrote it into its folder, and it goes
/// there instead of into `out`. `None` leaves the folder's files as they are.
fn deliver(from: &Path, out: &Path, stem: &str, report_to: Option<&Path>) -> std::io::Result<()> {
    if let Some(path) = report_to {
        let tried = from.join(TRY_VERIFICATION_REPORT);
        if tried.exists() {
            std::fs::copy(&tried, path)?;
            std::fs::remove_file(&tried)?;
        } else {
            // This run wrote none: an earlier run's must not pass for it.
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
    }
    for name in [
        release::MANIFEST_FILENAME.to_owned(),
        synth_mcp::evidence::EVIDENCE_FILE.to_owned(),
        "pnp.csv".to_owned(),
        format!("{stem}.fitness.json"),
        format!("{stem}.routing.json"),
    ] {
        if from.join(&name).exists() {
            continue;
        }
        match std::fs::remove_file(out.join(&name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    copy_dir(from, out)?;
    std::fs::remove_dir_all(from)
}

/// The board area of a written `.kicad_pcb`, from its Edge.Cuts lines and
/// rectangles, in mm².
fn kicad_pcb_area_mm2(path: &Path) -> Option<f64> {
    let text = std::fs::read_to_string(path).ok()?;
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for item in text.split("(gr_").skip(1) {
        let head: String = item.chars().take(600).collect();
        if !head.contains("Edge.Cuts") {
            continue;
        }
        for key in ["(start ", "(end "] {
            if let Some(at) = head.find(key) {
                let mut numbers = head[at + key.len()..]
                    .split([' ', ')'])
                    .filter_map(|n| n.parse::<f64>().ok());
                if let (Some(x), Some(y)) = (numbers.next(), numbers.next()) {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
    }
    (x1 > x0 && y1 > y0).then_some((x1 - x0) * (y1 - y0))
}

/// The verification report a size run as a process of its own writes into
/// its folder, for the parent to hand on; see [`deliver`].
const TRY_VERIFICATION_REPORT: &str = ".synth-try-verification.json";

/// A try this close to clean is worth another seed at the same size. One
/// further off is a board too tight to route: the next size is tried at once.
const NEAR_MISS: u64 = 3;

/// What trying the sizes side by side came to.
enum SizesAtOnce {
    /// Not attempted: the export runs one size after another.
    NotRun,
    /// A board was kept, or the export was refused: the exit code to end on.
    Done(u8),
    /// Every size was tried and none routed clean.
    NoneClean,
}

/// Export every size at the same time, each as this program run
/// again for one size (`SYNTH_PLACEMENT_TRY`) into a folder of its own, and
/// keep the smallest that routes clean in `out`.
///
/// The answer does not depend on which finishes first: a size is kept only
/// once every smaller one has failed, and a size's seeds run in order. A size
/// that misses by `near_miss` problems or fewer gets its next seed, up to
/// `tries`; one further off is given up. An export that writes no routing
/// report was refused before it routed (or asked not to route), which no
/// other size changes: its output and exit code are this run's. The same goes
/// for one whose router could not run.
#[cfg(unix)]
fn export_sizes_at_once(
    out: &Path,
    stem: &str,
    sizes: usize,
    tries: u64,
    near_miss: u64,
    verification_report: Option<&Path>,
) -> SizesAtOnce {
    use std::process::{Command, Stdio};
    use synth_router::process::{GroupChild, spawn_group};

    enum State {
        /// Not started: the larger sizes wait for the smallest's first try.
        Waiting,
        Running(u64, GroupChild),
        Clean(u64, u8),
        Failed,
    }
    let Ok(program) = std::env::current_exe() else {
        return SizesAtOnce::NotRun;
    };
    let folder = |tier: usize, seed: u64| next_to(out, &format!(".size{tier}-{seed}"));
    let log = |tier: usize, seed: u64, stream: &str| {
        next_to(out, &format!(".size{tier}-{seed}.{stream}"))
    };
    let start = |tier: usize, seed: u64| -> Option<GroupChild> {
        let _ = std::fs::remove_dir_all(folder(tier, seed));
        if let Some(parent) = out.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // The smallest size is the one wanted; the larger ones run at low
        // priority so that trying them costs it nothing on a busy machine.
        let mut command = if tier == 0 {
            Command::new(&program)
        } else {
            let mut nice = Command::new("nice");
            nice.args(["-n", "10"]).arg(&program);
            nice
        };
        command
            .args(std::env::args_os().skip(1))
            .env("SYNTH_PLACEMENT_TRY", format!("{tier},{seed}"))
            .env("SYNTH_PLACEMENT_TRY_OUT", folder(tier, seed))
            .stdin(Stdio::null())
            .stdout(std::fs::File::create(log(tier, seed, "stdout")).ok()?)
            .stderr(std::fs::File::create(log(tier, seed, "stderr")).ok()?);
        // A group of its own, so the router and KiCad it starts are stopped
        // with it, also when this export is itself stopped.
        spawn_group(&mut command).ok()
    };
    let stop = |running: &mut GroupChild| {
        let child = &mut running.child;
        let _ = Command::new("kill")
            .args(["-TERM", "--", &format!("-{}", child.id())])
            .status();
        let _ = child.wait();
    };
    let replay = |tier: usize, seed: u64| {
        use std::io::Write;
        if let Ok(text) = std::fs::read(log(tier, seed, "stdout")) {
            let _ = std::io::stdout().write_all(&text);
        }
        if let Ok(text) = std::fs::read(log(tier, seed, "stderr")) {
            let _ = std::io::stderr().write_all(&text);
        }
    };
    let tidy = |tier: usize, seed: u64| {
        let _ = std::fs::remove_file(log(tier, seed, "stdout"));
        let _ = std::fs::remove_file(log(tier, seed, "stderr"));
    };

    // The smallest size goes first and alone: most boards route clean at it,
    // and they should not pay for sizes they never need. Once its first try
    // has failed, every other size starts beside its next seed.
    let Some(first) = start(0, 0) else {
        return SizesAtOnce::NotRun;
    };
    // The tries write elsewhere, so an earlier run's release record is
    // withdrawn here: it must not outlive this export, however it ends.
    withdraw_release_record(out);
    let mut states: Vec<State> = vec![State::Running(0, first)];
    states.extend((1..sizes).map(|_| State::Waiting));
    let result = loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let mut refused = None;
        for tier in 0..sizes {
            let State::Running(seed, child) = &mut states[tier] else {
                continue;
            };
            let seed = *seed;
            let Ok(Some(exit)) = child.child.try_wait() else {
                continue;
            };
            let code = exit
                .code()
                .map_or(1, |code| u8::try_from(code).unwrap_or(1));
            let dir = folder(tier, seed);
            let report = std::fs::read_to_string(dir.join(format!("{stem}.routing.json")))
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            let Some(report) = report else {
                refused = Some((tier, seed, code));
                break;
            };
            if router_missing(&report) {
                refused = Some((tier, seed, code));
                break;
            }
            let clean = report["state"] == "routed";
            let area = kicad_pcb_area_mm2(&dir.join(format!("{stem}.kicad_pcb"))).unwrap_or(0.0);
            eprintln!(
                "placement: size {tier}, try {seed}: {} {area:.0} mm2",
                if clean { "routed clean" } else { "not clean" }
            );
            if clean {
                states[tier] = State::Clean(seed, code);
                continue;
            }
            let drc = &report["validation"]["kicad_drc"];
            let near = drc["errors"]
                .as_u64()
                .zip(drc["unconnected"].as_u64())
                .is_some_and(|(errors, open)| errors + open <= near_miss);
            // A try that was not kept leaves nothing beside the output folder.
            let _ = std::fs::remove_dir_all(&dir);
            tidy(tier, seed);
            states[tier] = match (near && seed + 1 < tries).then(|| start(tier, seed + 1)) {
                Some(Some(next)) => State::Running(seed + 1, next),
                _ => State::Failed,
            };
            for (size, state) in states.iter_mut().enumerate() {
                if matches!(state, State::Waiting) {
                    *state = match start(size, 0) {
                        Some(child) => State::Running(0, child),
                        None => State::Failed,
                    };
                }
            }
        }
        if let Some((tier, seed, code)) = refused {
            let written = folder(tier, seed);
            if written.is_dir()
                && let Err(error) = deliver(&written, out, stem, verification_report)
            {
                eprintln!("could not write {}: {error}", out.display());
                break SizesAtOnce::Done(1);
            }
            replay(tier, seed);
            // It has ended, so there is nothing left to stop.
            tidy(tier, seed);
            states[tier] = State::Failed;
            break SizesAtOnce::Done(code);
        }
        // The smallest size still in play decides.
        match states
            .iter()
            .position(|state| !matches!(state, State::Failed))
        {
            None => break SizesAtOnce::NoneClean,
            Some(tier) => {
                if let State::Clean(seed, code) = states[tier] {
                    if let Err(error) = deliver(&folder(tier, seed), out, stem, verification_report)
                    {
                        eprintln!("could not write {}: {error}", out.display());
                        break SizesAtOnce::Done(1);
                    }
                    replay(tier, seed);
                    eprintln!("placement: kept size {tier}");
                    break SizesAtOnce::Done(code);
                }
            }
        }
    };
    for (tier, state) in states.iter_mut().enumerate() {
        match state {
            State::Running(seed, child) => {
                stop(child);
                let _ = std::fs::remove_dir_all(folder(tier, *seed));
                tidy(tier, *seed);
            }
            State::Clean(seed, _) => {
                let _ = std::fs::remove_dir_all(folder(tier, *seed));
                tidy(tier, *seed);
            }
            State::Failed | State::Waiting => {}
        }
    }
    result
}

#[cfg(not(unix))]
fn export_sizes_at_once(
    _: &Path,
    _: &str,
    _: usize,
    _: u64,
    _: u64,
    _: Option<&Path>,
) -> SizesAtOnce {
    SizesAtOnce::NotRun
}

/// Whether the design's placement sidecar leaves nothing to place. A design
/// that does not compile answers no: the export reports what is wrong with it.
fn placement_is_fixed(
    input: &Path,
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
) -> bool {
    let sidecars = synth_kicad::Sidecars::resolve_for(input);
    // Most designs have none, and need not be compiled twice.
    if sidecars.placement.is_none() {
        return false;
    }
    let compiled = || -> Option<synth_ir::Board> {
        let (source, file) = read_source(input).ok()?;
        let ast = synth_parser::parse(&source, file.clone()).ast?;
        let root = input.parent().map_or_else(|| ".".into(), Path::to_path_buf);
        let resolved = synth_ir::resolve_imports(&ast, &synth_ir::FsImportLoader { root }, &file);
        let registry = load_registry_strict(registry_dir, user_registry, false).ok()?;
        synth_ir::lower(&resolved.program, &registry, &file).board
    };
    compiled().is_some_and(|board| synth_kicad::placement_is_fixed(&board, &sidecars))
}

/// The sizes the export tries, smallest first.
fn placement_sizes() -> Vec<synth_place::PlacementSize> {
    let size = |passive_mm, part_mm, dense_mm, rim_mm| synth_place::PlacementSize {
        gaps: synth_place::AnnealGaps {
            passive_mm,
            part_mm,
            dense_mm,
        },
        rim_mm,
    };
    vec![
        size(0.1, 0.15, 0.3, 0.1),
        size(0.2, 0.3, 0.6, 0.2),
        size(0.35, 0.5, 1.0, 0.3),
    ]
}

// strict_registry/validate_erc/force/allow_unverified_parts/repair_footprints
// are independent, non-exclusive CLI toggles (`--strict-registry`,
// `--validate-erc`, `--force`, `--allow-unverified-parts`,
// `--repair-footprints`) — an enum would need a variant per combination for
// no clarity gain.
#[allow(clippy::fn_params_excessive_bools)]
fn export_kicad(
    input: &Path,
    registry_dir: Option<&Path>,
    user_registry: Option<&Path>,
    strict_registry: bool,
    out_dir: &Path,
    manufacturer_profile: Option<&str>,
    cost_report_path: Option<&Path>,
    corrections_path: Option<&Path>,
    fab: synth_kicad::FabRequest,
    validate_erc: bool,
    pcb_only: bool,
    pnp: bool,
    verification_report: Option<&Path>,
    force: bool,
    repair_footprints: bool,
    dry_run: bool,
    spacing_mm: Option<f64>,
    safe: bool,
    allow_unverified_parts: bool,
    autoroute: bool,
    router: Option<ExternalRouter>,
    freerouting_jar: Option<&Path>,
    freerouting_java: Option<&Path>,
    fastroute_binary: Option<&Path>,
    oxitrace_binary: Option<&Path>,
    tau_binary: Option<&Path>,
    trouting_repo: Option<&Path>,
    trouting_python: Option<&Path>,
    pcb_router_binary: Option<&Path>,
    pcb_router_python: Option<&Path>,
    kicad_routing_tools_repo: Option<&Path>,
    kicad_routing_tools_python: Option<&Path>,
    krt_escalation: KrtEscalation,
    krt_fab_tier: KrtFabTier,
    krt_fab_overrides: Option<&Path>,
    krt_same_net_pad_clearance: f64,
    krt_via_cost: Option<u32>,
    krt_allow_via_in_pad: bool,
    krt_fast: bool,
    fine_pitch_advisory: bool,
    best_of: bool,
    allow_incomplete: bool,
    place_route_iterate: bool,
    place_route_budget_secs: u64,
    dfm_gate: bool,
) -> anyhow::Result<u8> {
    if autoroute {
        // Still parsed, so an existing script fails with something
        // actionable instead of "unexpected argument".
        anyhow::bail!(
            "--autoroute was removed: Synth no longer routes copper itself. Every export \\
             now runs --router <engine> (default: tau, or fastroute without it) and validates the result \\
             independently. Drop the flag, or pass --router fastroute to select \\
             an external checkout."
        );
    }
    // A draft is the one export that is allowed to be un-routed, and an
    // un-routed board must never produce fabrication artifacts. Check the
    // combination here, before any file is written: `run_fab` runs before the
    // final validation gate, so otherwise `--allow-incomplete --gerbers`
    // would emit Gerbers from an unrouted board and only then fail. `--force`
    // is not a way around this either — fabrication artifacts from a draft are
    // never release evidence.
    if allow_incomplete && !fab.is_empty() {
        anyhow::bail!(
            "--allow-incomplete cannot be combined with fabrication artifacts \
             (--gerbers / --drill / --step): a draft export is never fabricable. \
             Export the draft first, route and validate it, then run the export \
             again without --allow-incomplete to produce the manufacturing package."
        );
    }

    // An earlier run's release record must not outlive this one. A successful
    // export writes both files again at the end; any refusal or failure on the
    // way (parse error, missing registry, a design that drops parts) leaves
    // the directory without a READY verdict for a package it no longer matches.
    withdraw_release_record(out_dir);

    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let ast = parse
        .ast
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("parse failed; not exporting"))?;
    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    write_diagnostics_to_stderr(&resolved.diagnostics)?;
    let registry = load_registry_strict(registry_dir, user_registry, strict_registry)?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    write_diagnostics_to_stderr(&lowered.diagnostics)?;

    // Footprint repair (§R15.9) is opt-in. A part whose `kicad_footprint`
    // names a footprint that is not installed is almost always a mistyped
    // name, and the right one is normally already in the local library — but
    // writing the correction into the Tier-2 user registry is a persistent
    // override, so only `--repair-footprints` does it. With the match both
    // confident and unambiguous, the correction is written (or previewed
    // with `--dry-run`), logged at WARN with its path, and the design is
    // re-lowered against it, so everything downstream sees the fix.
    //
    // Deliberately not done for ambiguous matches, and deliberately never
    // for pin numbers: a wrong footprint is recoverable because a footprint
    // either exists or does not, whereas an invented pin designator produces
    // a board that routes and passes every check while being unbuildable.
    let repair = match (repair_footprints, dry_run) {
        (false, _) => FootprintRepair::Off,
        (true, false) => FootprintRepair::Write,
        (true, true) => FootprintRepair::DryRun,
    };
    let lowered = match repair_unresolvable_footprints(
        lowered.board.as_ref(),
        &registry,
        user_registry,
        registry_dir,
        &file,
        repair,
    ) {
        Some(()) => {
            // Re-read the registry so the freshly written Tier-2 overlay
            // shadows the entry the repair just corrected, then re-lower so
            // every later stage sees the fixed footprint.
            let repaired_registry =
                load_registry_strict(registry_dir, user_registry, strict_registry)?;
            let lowered = synth_ir::lower(&resolved.program, &repaired_registry, &file);
            write_diagnostics_to_stderr(&lowered.diagnostics)?;
            lowered
        }
        None => lowered,
    };
    refuse_compile_errors(
        "exporting",
        &[&parse.diagnostics, &resolved.diagnostics],
        &lowered.diagnostics,
    )?;
    let board = lowered
        .board
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("lowering produced no IR; not exporting"))?;
    // `--spacing` wins over the board file. The range is checked by the ERC
    // rule below, so a typed value outside it is a blocking diagnostic that
    // `--force` lets through, never a silent clamp.
    let spaced_board;
    let board = match spacing_mm {
        Some(mm) => {
            let mut copy = board.clone();
            copy.placement_spacing_nm = Some((mm * 1e6).round() as i64);
            spaced_board = copy;
            &spaced_board
        }
        None => board,
    };
    // No named router: the design selects (Tau by default, FastRoute when
    // Tau is unavailable, or KiCadRoutingTools
    // for an escape request).
    let router = router.unwrap_or_else(|| {
        let mut tools = synth_router::ToolPaths::from_env();
        if let Some(binary) = tau_binary {
            tools.tau_bin = Some(binary.to_path_buf());
        }
        let (recommended, reason) = recommended_external(board, &tools);
        if recommended != ExternalRouter::Fastroute {
            warn!(
                "no --router named; this design selects {}: {reason}",
                recommended.as_str()
            );
        }
        recommended
    });

    let mut overrides: Vec<release::OverrideRecord> = Vec::new();

    // Slice 7: Run Synth ERC validation before exporting
    // The operator's via-in-pad decision has to reach this gate, not only the
    // router. ERC runs first, so `--krt-allow-via-in-pad` was documented as an
    // override that could never fire: a board declaring `requires via_in_pad`
    // against an incapable tier failed `E-SYNTH-PROCESS-002` here and the
    // export stopped before anything asked whether an operator had signed for
    // it.
    let erc_config = synth_validate::ErcConfig {
        via_in_pad_override: krt_allow_via_in_pad,
        ..synth_validate::ErcConfig::default()
    };
    let erc_diags = synth_validate::run_erc_with_config(board, &file, &erc_config);
    write_diagnostics_to_stderr(&erc_diags)?;
    let has_erc_errors = erc_diags.iter().any(|d| d.severity.is_blocking());
    if has_erc_errors {
        if !force {
            anyhow::bail!("Synth ERC validation failed; use --force to export anyway");
        }
        let blocking = erc_diags
            .iter()
            .filter(|d| d.severity.is_blocking())
            .count();
        overrides.push(release::OverrideRecord::new(
            release::OverrideKind::ErcErrors,
            Vec::new(),
            format!("{blocking} blocking ERC diagnostic(s) suppressed by --force"),
        ));
        if erc_diags.iter().any(|d| d.code == "E-SYNTH-PLACE-005") {
            eprintln!(
                "warning: [E-SYNTH-PLACE-005] the typed placement spacing is outside the \
                 supported 1.0 mm to 5.0 mm range; using it because of --force"
            );
        }
    }

    // R15.9 footprint guarantee: every part on the board must resolve to a
    // real `.kicad_mod` footprint (imported via LCSC/EasyEDA, referenced from
    // stock KiCad, or shipped in the registry). Parts without one export with
    // a synthesized bounding-box fallback whose pad geometry is a guess —
    // not fabricable. Reject unless `--force`.
    let unfootprinted = synth_layout::kicad_footprint_loader::parts_without_real_footprint(board);
    if !unfootprinted.is_empty() {
        let list = unfootprinted.join(", ");
        if force {
            error!(
                "{banner} [E-SYNTH-EXPORT-001] exporting with synthesized \
                 bounding-box footprints for: {list} (--force). Pad geometry is a guess, \
                 not the manufacturer's land pattern.",
                banner = release::UNTRUSTED_BANNER
            );
            overrides.push(release::OverrideRecord::new(
                release::OverrideKind::BoundingBoxFootprints,
                unfootprinted.clone(),
                format!(
                    "{} part(s) exported with a synthesized land pattern",
                    unfootprinted.len()
                ),
            ));
        } else {
            error!(
                "[E-SYNTH-EXPORT-001] the following parts have no real `.kicad_mod` \
                 footprint and would export with a synthesized bounding-box fallback: {list}. \
                 Import real footprints (`synth part import lcsc` / `synth part import kicad`), \
                 ship them in the registry, or re-run with --force to export anyway."
            );
            return Ok(1);
        }
    }

    // Honour manual tuning: the schematic sidecar beside the source
    // (`<design>.schematic.layout.toml`, sheet millimetres) drives the
    // exported sheet. Resolved before the aesthetic ERC below so both
    // describe the same drawing.
    let sidecars = synth_kicad::Sidecars::resolve_for(input);
    let sidecar = sidecars.schematic.as_deref();

    // Aesthetic schematic ERC (E-SYNTH-SCHEM-*): advisory warnings
    // printed alongside the rule-based ERC; never blocks export.
    // Thresholds come from the design's `<design>.synth.erc.toml`
    // `[schematic]` section when present (Phase E), else the defaults.
    // `--pcb-only` has no schematic to review, so the layout is skipped.
    if !pcb_only {
        let pre_layout = synth_layout::layout_with_sidecar(board, sidecar)?;
        let pre_sheets = synth_layout::sheets::layout_sheets(board, pre_layout.clone(), sidecar);
        let mut schem_diags = synth_kicad::check_schem_erc_sheets_with_config(
            board,
            &pre_sheets,
            schem_erc_config_for(input),
        );
        synth_kicad::attach_schem_erc_locations(
            &mut schem_diags,
            board,
            &input.display().to_string(),
        );
        write_diagnostics_to_stderr(&schem_diags)?;
    }

    if let Some(notice) = synth_layout::SidecarKind::Schematic.migration_notice(input) {
        warn!("{notice}");
    }

    let options = router_options(
        router,
        freerouting_jar,
        freerouting_java,
        fastroute_binary,
        oxitrace_binary,
        tau_binary,
        trouting_repo,
        trouting_python,
        pcb_router_binary,
        pcb_router_python,
        kicad_routing_tools_repo,
        kicad_routing_tools_python,
        krt_escalation,
        krt_fab_tier,
        krt_fab_overrides,
        krt_same_net_pad_clearance,
        krt_via_cost,
        krt_allow_via_in_pad,
        krt_fast,
        fine_pitch_advisory,
    );

    // A missing engine is worth knowing before minutes of placement. No size can
    // route without one, so the board is placed once, by the plain placer, which
    // is where the size search would end.
    if !best_of && needs_router(board, input) {
        let mut request = synth_router::RouteRequest::new(input, out_dir, router.into());
        apply_tool_flags(&mut request.tools, &options);
        if let Some(failure) = synth_router::ready(&request).failure() {
            error!(
                "{} cannot run: {}. {} The board is exported without copper.",
                router.as_str(),
                failure.detail,
                failure.remediation
            );
            synth_place::set_placement_size(None);
            synth_place::set_anneal_off(true);
        }
    }

    // Opt-in place→route→re-place: route each candidate placement and keep
    // the one that routes best, rather than trusting the export path's
    // route-free estimate. Falls back to the normal choice when there is
    // nothing to gain or the engine is unavailable.
    let mut search_budget =
        synth_router::search_budget::SearchBudget::start(place_route_budget_secs);
    let (mut chosen_placement, chosen_order) = if place_route_iterate {
        select_placement_for_routing(
            board,
            &sidecars,
            router,
            &options,
            best_of,
            &mut search_budget,
        )?
        .map_or((None, Vec::new()), |(placement, order)| {
            (Some(placement), order)
        })
    } else {
        (None, Vec::new())
    };
    let export_result = |result: Result<
        synth_kicad::ExportResult,
        synth_kicad::ExportError,
    >|
     -> anyhow::Result<Result<synth_kicad::ExportResult, u8>> {
        match result {
            Ok(result) => Ok(Ok(result)),
            Err(synth_kicad::ExportError::PlacementValidation { diagnostics }) => {
                write_diagnostics_to_stderr(&diagnostics)?;
                error!(
                    "placement validation failed; the export was refused (--force does not override this)"
                );
                Ok(Err(EXIT_VALIDATION_ERRORS))
            }
            Err(error) => Err(anyhow::anyhow!("kicad export failed: {error}")),
        }
    };
    let mut result = match export_result(if pcb_only {
        synth_kicad::export_pcb_only(board, out_dir, &sidecars, pnp)
    } else {
        match &chosen_placement {
            Some(placement) => {
                synth_kicad::export_with_placement(board, out_dir, &sidecars, placement, pnp)
            }
            None => synth_kicad::export_with_sidecars(board, out_dir, &sidecars, pnp),
        }
    })? {
        Ok(result) => result,
        Err(code) => return Ok(code),
    };
    // The message names the parts; the title alone gives nothing to act on.
    write_diagnostics(&result.warnings, true)?;

    // The final export counts against the budget too, so the limit is worked out
    // after it: the router gets what the export left, never less than it needs to
    // deliver the board.
    let options = if place_route_iterate {
        let limit = search_budget
            .final_limit(std::time::Duration::from_secs(options.timeout_secs))
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "the placement search used the whole --place-route-budget-secs, so the final route was not started"
                )
            })?;
        options.with_timeout(Some(limit.as_secs()))
    } else {
        options
    };

    // Copper is generated by the external router, never by Synth — except
    // when the project brought its own copper in a sidecar. That copper is
    // merged and validated without an engine; the export above is still the
    // un-routed baseline.
    let imported_copper = route_imported_copper(board, &result, input, router, &options)?;
    let has_imported_copper = imported_copper.is_some();
    let mut routing = match imported_copper {
        Some(report) => report,
        None => route_externally(
            board,
            &result,
            input,
            router,
            &options,
            best_of.into(),
            &chosen_order,
        )?,
    };

    // The RePlAce seam is opt-in, but a placement the router cannot finish
    // must not ship. Judge the placement by its own routed export: if that
    // route is not clean, re-export the default placement and route it as the
    // production path would. This is the same board `upstream/main` produces.
    let sidecar_layout = sidecars
        .placement
        .as_ref()
        .is_some_and(|path| path.exists());
    if chosen_placement.is_none()
        && !has_imported_copper
        && synth_place::replace_enabled()
        && !sidecar_layout
    {
        let unavailable = routing.state == synth_router::RouteState::RouterUnavailable;
        match replace_gate_action(unavailable, replace_route_is_clean(&routing)) {
            GateAction::Keep => {}
            GateAction::RetryDefault => {
                eprintln!(
                    "REPLACE fallback: the tuned placement did not route clean; \
                     retrying the default placement"
                );
                chosen_placement = None;
                discard_routed_artifacts(&routing.artifacts);
                result = match export_result(synth_kicad::export_with_sidecars_default(
                    board, out_dir, &sidecars, pnp,
                ))? {
                    Ok(result) => result,
                    Err(code) => return Ok(code),
                };
                routing =
                    route_externally(board, &result, input, router, &options, best_of.into(), &[])?;
            }
            GateAction::DefaultUnrouted => {
                match &routing.failure {
                    Some(failure) => eprintln!(
                        "REPLACE fallback: the router is unavailable ({}); \
                         exporting the default placement. {}",
                        failure.detail, failure.remediation
                    ),
                    None => eprintln!(
                        "REPLACE fallback: the router is unavailable; \
                         exporting the default placement"
                    ),
                }
                chosen_placement = None;
                result = match export_result(synth_kicad::export_with_sidecars_default(
                    board, out_dir, &sidecars, pnp,
                ))? {
                    Ok(result) => result,
                    Err(code) => return Ok(code),
                };
            }
        }
    }

    // Signal integrity and power integrity on the routed copper. The rules
    // need the routed board, not the placement, so they run here on the file
    // the router produced. Blocking findings stop the export unless --force.
    let (drc_profile, limits_source) = synth_drc::ManufacturerProfile::resolve_for_board(board);
    info!("limits: checked against {limits_source}");
    // Read the delivered copper, not the baseline path: the router may deliver
    // its board elsewhere, and reading the un-routed baseline would make these
    // rules silently no-op.
    let delivered = routing
        .artifacts
        .delivered
        .clone()
        .unwrap_or_else(|| result.pcb_path.clone());
    let si_board = routing
        .artifacts
        .candidate
        .clone()
        .filter(|path| path.exists())
        .unwrap_or_else(|| delivered.clone());
    let synth_violations = synth_drc_on_routed(board, &si_board, &drc_profile);
    let blocking = print_signal_integrity(&synth_violations);
    if blocking > 0 && !force {
        error!(
            "the routed board has {blocking} blocking signal/power-integrity finding(s); \
             fix the routing or use --force to export anyway."
        );
        return Ok(1);
    }

    if manufacturer_profile.is_some_and(|profile| {
        profile.eq_ignore_ascii_case("jlcpcb") || profile.eq_ignore_ascii_case("jlc")
    }) {
        write_jlcpcb_bundle(
            board,
            &result,
            chosen_placement.as_ref(),
            &sidecars,
            cost_report_path,
            corrections_path,
        )?;
    }

    info!("wrote {}", result.project_path.display());
    info!("wrote {}", result.schematic_path.display());
    info!("wrote {}", result.library_path.display());
    info!("wrote {}", result.pcb_path.display());
    info!("wrote {}", result.bom_path.display());

    let mut fab_evidence = None;
    if !fab.is_empty() {
        // R15.3 trust boundary: a fab submission (gerbers/drill/step) must
        // not silently include parts nobody has reviewed. Interactive
        // preview/validation stay non-blocking (`W-SYNTH-PART-UNVERIFIED`
        // is a warning there); manufacturing export is where it becomes a
        // hard gate, per §18.8.2.
        if let Some(refusal) = structural_refusal(board) {
            error!("{refusal}");
            return Ok(1);
        }
        let unverified = parts_unverified(board);
        if !unverified.is_empty() {
            let list = unverified.join(", ");
            if !allow_unverified_parts {
                error!(
                    "[W-SYNTH-PART-UNVERIFIED] refusing fab export: the following parts \
                     have no reviewer (`[provenance].reviewed_by` empty): {list}. Review them \
                     and set `reviewed_by`, or re-run with --allow-unverified-parts to submit \
                     anyway."
                );
                return Ok(1);
            }
            error!(
                "{banner} [W-SYNTH-PART-UNVERIFIED] fab export includes parts no one \
                 has reviewed: {list} (--allow-unverified-parts).",
                banner = release::UNTRUSTED_BANNER
            );
            overrides.push(release::OverrideRecord::new(
                release::OverrideKind::UnverifiedParts,
                unverified.clone(),
                format!("{} part(s) have no reviewer", unverified.len()),
            ));
        }
        match synth_kicad::run_fab(&result.pcb_path, out_dir, &fab) {
            Ok(artifacts) => {
                if let Some(dir) = artifacts.gerbers_dir {
                    info!("wrote gerbers into {}", dir.display());
                }
                if let Some(dir) = artifacts.drill_dir {
                    info!("wrote drill files into {}", dir.display());
                }
                if let Some(path) = artifacts.step_path {
                    info!("wrote {}", path.display());
                }
                fab_evidence = Some(synth_diagnostics::NativeCheckEvidence::concluded(
                    FAB_STAGE,
                    synth_drc::kicad_cli::binary(),
                    Vec::new(),
                    0,
                ));
            }
            Err(e) => {
                let mut evidence = synth_diagnostics::NativeCheckEvidence::unknown(
                    FAB_STAGE,
                    synth_drc::kicad_cli::binary(),
                    Vec::new(),
                    e.unknown_reason(),
                    format!("kicad-cli fab export failed: {e}"),
                )
                .with_version(synth_drc::kicad_cli::version());
                if let Some(stderr) = e.stderr() {
                    evidence = evidence.with_stderr(stderr);
                }
                fab_evidence = Some(evidence);
            }
        }
    }

    let production = !fab.is_empty();
    let mut native = Vec::new();
    if let Some(evidence) = fab_evidence {
        if !evidence.is_trusted() {
            report_unavailable_check(&evidence);
        }
        native.push(evidence);
    }

    // Slice 3: Run KiCad ERC if requested
    let mut has_kicad_erc_errs = false;
    if validate_erc && !pcb_only {
        info!(
            "running kicad-cli sch erc on {}",
            result.schematic_path.display()
        );
        let erc = synth_kicad::run_kicad_erc(&result.schematic_path);
        if erc.evidence.status == NativeCheckStatus::Unknown {
            report_unavailable_check(&erc.evidence);
        } else {
            if erc.violations.is_empty() {
                info!("kicad-cli sch erc: 0 violations found");
            } else {
                for v in &erc.violations {
                    if v.is_error() {
                        error!(
                            "[kicad-erc] {}: [{}] {}",
                            v.severity, v.violation_type, v.description
                        );
                    } else {
                        warn!(
                            "[kicad-erc] {}: [{}] {}",
                            v.severity, v.violation_type, v.description
                        );
                    }
                }
            }
            has_kicad_erc_errs = erc.errors().next().is_some();
        }
        native.push(erc.evidence);
    }

    // KiCad DRC over the delivered board.
    //
    // Reuse the run the routing pipeline already performed rather than
    // invoking KiCad a second time: two runs over the same board can
    // disagree if the board changed in between, and the one that actually
    // gated installation is the one whose result matters. When routing did
    // not produce a DRC result at all, the check is run here so the gate
    // still has evidence.
    let mut has_kicad_drc_errors = false;
    let drc = match routing.validation.as_ref().and_then(|v| v.kicad_drc) {
        Some(counts) => {
            let performed = routing
                .validation
                .as_ref()
                .is_some_and(|v| !v.unavailable_checks.iter().any(|c| c.contains("drc")));
            synth_drc::replay(&counts.into(), performed)
        }
        None => synth_drc::run_kicad_cli_drc(&result.pcb_path),
    };
    if drc.evidence.status == NativeCheckStatus::Unknown {
        report_unavailable_check(&drc.evidence);
    } else {
        for v in &drc.violations {
            error!("[kicad-drc] [{}] {}", v.code, v.message);
        }
        has_kicad_drc_errors = !drc.violations.is_empty();
        report_drc_counts(&drc.counts);
    }
    let release_drc_blocked = production && drc.counts.blocking_count() > 0;
    if release_drc_blocked {
        error!(
            "release export blocked: KiCad DRC is not clean ({}); \
             --force does not override this.",
            drc.counts
        );
    }
    native.push(drc.evidence);

    // Manufacturability is read from the board that ships. Every export
    // records it; only a release export (fab files requested) run with
    // `--dfm-gate` is stopped by a Danger finding. The gate is opt-in until
    // the rules are calibrated against the fab's own tool.
    let (dfm_evidence, dfm_report) = dfm_stage(&delivered, &drc_profile, dfm_gate);
    let dfm_danger = dfm_report
        .as_ref()
        .map_or(0, synth_drc::dfm::DfmReport::danger_count);
    let release_dfm_blocked = dfm_blocks_release(production, dfm_gate, dfm_report.as_ref());
    if let Some(report) = &dfm_report {
        if release_dfm_blocked {
            for finding in &report.findings {
                if matches!(finding.severity, synth_drc::dfm::DfmSeverity::Danger) {
                    error!(
                        "[dfm] {:?}: [{}] {}",
                        finding.severity, finding.rule, finding.message
                    );
                } else {
                    warn!(
                        "[dfm] {:?}: [{}] {}",
                        finding.severity, finding.rule, finding.message
                    );
                }
            }
            error!(
                "release export blocked: DFM found {dfm_danger} Danger finding(s) ({}); \
                 --force does not override this.",
                dfm_evidence.detail.as_deref().unwrap_or_default()
            );
        } else if !report.findings.is_empty() {
            for line in &dfm_evidence.findings {
                warn!("[dfm] {line}");
            }
            warn!(
                "DFM found {} finding(s) a fab would flag ({}); each is listed above \
                 and in the verification report.{}",
                report.findings.len(),
                dfm_evidence.detail.as_deref().unwrap_or_default(),
                if !dfm_gate {
                    " Pass --dfm-gate to let Danger findings block a release export."
                } else if !production {
                    " --dfm-gate blocks only a release export (--gerbers and similar); \
                     this export is not one."
                } else {
                    ""
                }
            );
        }
    }
    if dfm_report.is_none() && (dfm_evidence.advisory || !production) {
        warn!(
            "the DFM check could not read the board ({}); it is recorded as unknown \
             and {}.",
            dfm_evidence.detail.as_deref().unwrap_or_default(),
            if dfm_gate {
                "--dfm-gate blocks only a release export (--gerbers and similar), \
                 which this export is not"
            } else {
                "does not block without --dfm-gate"
            }
        );
    }
    native.push(dfm_evidence);

    let blocked_by_unknown: Vec<_> = native
        .iter()
        .filter(|e| e.status == NativeCheckStatus::Unknown && !e.advisory)
        .filter(|e| production || e.stage == synth_kicad::ERC_STAGE)
        .collect();
    if !blocked_by_unknown.is_empty() {
        if production {
            error!(
                "UNTRUSTED / NOT FOR FABRICATION — this export has no native \
                 verification evidence:"
            );
        } else {
            error!("requested native verification could not be performed:");
        }
        for evidence in &blocked_by_unknown {
            warn!("{}", evidence.summary_line());
        }
        if blocked_by_unknown.iter().any(|e| e.stage != DFM_STAGE) {
            warn!(
                "An unavailable check is not a pass. Install KiCad (or set KICAD_CLI), \
                 then re-run; --force does not override this."
            );
        }
        if blocked_by_unknown.iter().any(|e| e.stage == DFM_STAGE) {
            warn!(
                "The dfm check reads the board file itself and needs no KiCad: fix the board \
                 file it could not read, or drop --dfm-gate; --force does not override this."
            );
        }
    }

    if let Some(path) = verification_report {
        write_verification_report(path, input, &native)?;
    }

    if has_kicad_drc_errors && force && !production {
        overrides.push(release::OverrideRecord::new(
            release::OverrideKind::NativeDrcErrors,
            Vec::new(),
            "KiCad PCB DRC violations suppressed by --force".to_string(),
        ));
    }

    // The routing run is part of the package's identity: which engine
    // generated the copper, at what version, and whether anyone checked it.
    // An unvalidated route downgrades the manifest for the same reason an
    // override does.
    let run_record = request_run_record_path(board, &result);
    let manifest = release::ReleaseManifest::new(
        &format!("synth-cli {}", env!("CARGO_PKG_VERSION")),
        input,
        !fab.is_empty(),
        overrides,
        release::reviewer_state(board),
    )
    .with_synthetic_symbols(release::synthetic_symbol_parts(board))
    .with_claims(board.claims.clone())
    .with_signal_integrity(&synth_violations)
    .with_release_blocked(release_drc_blocked || release_dfm_blocked)
    .with_routing(Some(release::RoutingState::from_report(
        &routing,
        &run_record,
    )));
    let manifest_path = manifest
        .write_to(out_dir)
        .map_err(|e| anyhow::anyhow!("could not write the release manifest: {e}"))?;
    info!("wrote {}", manifest_path.display());
    write_export_evidence(
        input,
        registry_dir,
        out_dir,
        &routing,
        &synth_violations,
        &native,
    );
    for note in manifest
        .routing
        .iter()
        .flat_map(|r| r.fabrication_notes.iter())
    {
        info!("fabrication note: {note}");
    }
    if let Some(banner) = manifest.banner() {
        warn!("{banner}");
    }

    // --safe conflicts with the override flags at parse time; this is the
    // second half of the promise. Safe mode asserts the package it produced
    // is actually clean, so a path that records an override without a flag
    // behind it cannot slip through a release gate either.
    if safe && manifest.has_overrides() {
        error!(
            "--safe was requested but the export recorded {} override(s); see {}",
            manifest.overrides.len(),
            manifest_path.display()
        );
        return Ok(EXIT_VALIDATION_ERRORS);
    }

    // A draft export is explicitly allowed to be un-routed: it exists so an
    // external router can complete it, or so a human can review it. Say so
    // loudly, because the artifacts it writes are otherwise indistinguishable
    // from a release.
    if allow_incomplete && !routing.is_fabrication_ready() {
        warn!(
            "DRAFT / NOT FOR FABRICATION — exporting an un-routed board: {}",
            routing.summary()
        );
        warn!(
            "the un-routed baseline is preserved beside the export for review or \
             for an external router to complete; the routing run record names it."
        );
    }

    let has_errors = parse.has_errors()
        || lowered.has_errors()
        || (has_erc_errors && !force)
        || (has_kicad_drc_errors && !force)
        || release_drc_blocked
        || release_dfm_blocked
        || has_kicad_erc_errs
        || !blocked_by_unknown.is_empty()
        // Fail-closed: an un-routed export is not fabricable, and neither
        // is a board whose router could not run or whose copper failed
        // independent validation. `--force` deliberately does not override
        // this, for the same reason it does not override a KiCad DRC error.
        // `--allow-incomplete` is the one deliberate exception: it produces
        // a draft, and never a release-ready package.
        || (!routing.is_fabrication_ready() && !allow_incomplete);
    Ok(if has_errors {
        EXIT_VALIDATION_ERRORS
    } else {
        EXIT_SUCCESS
    })
}

fn sanitize_bundle_name(value: &str) -> String {
    let sanitized: String = value
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                character
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "variant".into()
    } else {
        sanitized
    }
}

fn write_jlcpcb_bundle(
    board: &synth_ir::Board,
    result: &synth_kicad::ExportResult,
    chosen_placement: Option<&synth_place::Placement>,
    sidecars: &synth_kicad::Sidecars,
    cost_report_path: Option<&Path>,
    corrections_path: Option<&Path>,
) -> anyhow::Result<()> {
    let cost_report = cost_report_path.ok_or_else(|| {
        anyhow::anyhow!(
            "--profile jlcpcb requires --cost-report with a frozen synth.cost-report.v1 JSON"
        )
    })?;
    let cost_report_bytes = std::fs::read(cost_report)?;
    let corrections: Vec<synth_kicad::PlacementCorrection> = corrections_path
        .map(std::fs::read_to_string)
        .transpose()?
        .map(|source| serde_json::from_str(&source))
        .transpose()?
        .unwrap_or_default();
    let placement = match chosen_placement {
        Some(placement) => (*placement).clone(),
        None => synth_kicad::placement_for_export(board, sidecars).map_err(|error| {
            anyhow::anyhow!("could not resolve placement for JLCPCB bundle: {error}")
        })?,
    };
    let mut files = std::collections::BTreeMap::<String, Vec<u8>>::new();
    files.insert("cost-report.json".into(), cost_report_bytes);
    let variants: Vec<(String, Option<&synth_ir::Variant>)> = if board.variants.is_empty() {
        vec![("base".into(), None)]
    } else {
        board
            .variants
            .iter()
            .map(|variant| (variant.name.clone(), Some(variant)))
            .collect()
    };
    for (name, variant) in variants {
        let lock = match variant {
            Some(variant) => synth_ir::lock_board(board, Some(variant)),
            None => synth_ir::lock_board(board, None),
        }
        .map_err(|error| anyhow::anyhow!("JLCPCB procurement lock rejected for {name}: {error}"))?;
        let bom = synth_kicad::build_jlcpcb_bom_csv(board, &lock)
            .map_err(|error| anyhow::anyhow!("JLCPCB BOM rejected for {name}: {error}"))?;
        let cpl = synth_kicad::build_jlcpcb_cpl_csv(board, &placement, &lock, &corrections)
            .map_err(|error| anyhow::anyhow!("JLCPCB CPL rejected for {name}: {error}"))?;
        let suffix = if name == "base" {
            String::new()
        } else {
            format!(".{}", sanitize_bundle_name(&name))
        };
        files.insert(format!("bom-jlcpcb{suffix}.csv"), bom.into_bytes());
        files.insert(format!("cpl-jlcpcb{suffix}.csv"), cpl.csv.into_bytes());
        files.insert(
            format!("procurement{suffix}.json"),
            serde_json::to_vec_pretty(&lock)?,
        );
        files.insert(
            format!("assembly-review{suffix}.json"),
            serde_json::to_vec_pretty(&cpl.corrections)?,
        );
    }
    for (name, bytes) in &files {
        std::fs::write(result.out_dir.join(name), bytes)?;
    }
    let mut manifest_files = std::collections::BTreeMap::new();
    collect_bundle_files(&result.out_dir, &result.out_dir, &mut manifest_files)?;
    manifest_files.remove("manifest.json");
    let manifest = synth_kicad::build_bundle_manifest(&manifest_files, env!("CARGO_PKG_VERSION"));
    std::fs::write(
        result.out_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    info!(
        "wrote JLCPCB manufacturing bundle to {}",
        result.out_dir.display()
    );
    Ok(())
}

fn collect_bundle_files(
    root: &Path,
    directory: &Path,
    files: &mut std::collections::BTreeMap<String, Vec<u8>>,
) -> anyhow::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_bundle_files(root, &path, files)?;
        } else {
            let relative = path
                .strip_prefix(root)
                .map_err(|error| anyhow::anyhow!("bundle path error: {error}"))?
                .to_string_lossy()
                .replace('\\', "/");
            files.insert(relative, std::fs::read(path)?);
        }
    }
    Ok(())
}

const FAB_STAGE: &str = "kicad_fab";
const DFM_STAGE: &str = "dfm";

fn report_drc_counts(counts: &synth_drc::DrcCounts) {
    let line = format!("kicad-cli pcb drc: {counts}");
    if counts.is_clean() {
        info!("{line} (Phase 13 Zero-DRC gate clean)");
    } else {
        info!("{line}");
        debug!(
            "unconnected pads belong to a net but have no copper path yet; \
             warnings are advisory, not rule violations"
        );
    }
}

fn report_unavailable_check(evidence: &synth_diagnostics::NativeCheckEvidence) {
    warn!("{}", evidence.summary_line());
    debug!("tool: {}", evidence.tool);
    if let Some(version) = &evidence.tool_version {
        debug!("version: {version}");
    }
    if !evidence.command.is_empty() {
        debug!("command: {}", evidence.command.join(" "));
    }
    if let Some(detail) = &evidence.detail {
        debug!("detail: {detail}");
    }
    if let Some(stderr) = &evidence.stderr {
        debug!("stderr: {}", stderr.replace('\n', "\n          "));
    }
}

/// Whether the DFM stage stops a release export: gated, and either a Danger
/// finding or a board it could not read (`report` is `None`), which is never clean.
fn dfm_blocks_release(
    production: bool,
    gate: bool,
    report: Option<&synth_drc::dfm::DfmReport>,
) -> bool {
    production && gate && report.is_none_or(|r| r.danger_count() > 0)
}

/// The manufacturability stage: what a fab's DFM tool would flag on the
/// board that ships. A board that cannot be read is `unknown`, never clean.
fn dfm_stage(
    pcb: &Path,
    profile: &synth_drc::ManufacturerProfile,
    gate: bool,
) -> (NativeCheckEvidence, Option<synth_drc::dfm::DfmReport>) {
    const TOOL: &str = "synth-drc";
    let text = match std::fs::read_to_string(pcb) {
        Ok(text) => text,
        Err(e) => {
            let detail = format!("cannot read {}: {e}", pcb.display());
            let evidence = NativeCheckEvidence::unknown(
                DFM_STAGE,
                TOOL,
                Vec::new(),
                UnknownReason::ReportUnreadable,
                detail,
            )
            .with_advisory(!gate);
            return (evidence, None);
        }
    };
    match synth_drc::dfm::check_dfm(&text, profile) {
        Err(e) => {
            let evidence = NativeCheckEvidence::unknown(
                DFM_STAGE,
                TOOL,
                Vec::new(),
                UnknownReason::ReportMalformed,
                e.to_string(),
            )
            .with_advisory(!gate);
            (evidence, None)
        }
        Ok(report) => {
            let mut evidence =
                NativeCheckEvidence::concluded(DFM_STAGE, TOOL, Vec::new(), report.danger_count());
            let counts: Vec<String> = report
                .counts()
                .iter()
                .map(|((rule, severity), n)| format!("{rule} {severity:?} {n}").to_lowercase())
                .collect();
            let mut parts = counts;
            if report.unchecked_silk_text > 0 {
                parts.push(format!(
                    "{} silk text item(s) not measured",
                    report.unchecked_silk_text
                ));
            }
            if report.unchecked_silk_graphics > 0 {
                parts.push(format!(
                    "{} silk curve(s) not measured",
                    report.unchecked_silk_graphics
                ));
            }
            let detail = parts.join(", ");
            let mut unsupported = vec![
                "pth_to_trace: graded Warning only, known not to match JLCDFM".to_string(),
                "silk_text_clearance: text is counted, not measured".to_string(),
                "filled_silk: ink covering a pad or hole is tested at sampled points, not by exact area".to_string(),
                "solder_mask_opening: only pad openings are measured; a via's tenting/covering is not read".to_string(),
            ];
            // Assumed figures only matter when their rule ran on this profile.
            if profile.min_silk_to_hole_nm > 0 {
                unsupported.push(format!(
                    "silk_to_hole: {} um floor assumed, not published by JLC",
                    profile.min_silk_to_hole_nm / 1000
                ));
            }
            if profile.min_pad_to_pad_nm > 0 {
                unsupported.push(format!(
                    "copper_merge_tolerance: {} um uncalibrated",
                    profile.copper_merge_below_nm / 1000
                ));
            }
            if report.unchecked_silk_graphics > 0 {
                unsupported.push(format!(
                    "silk_curves: {} curve or legacy arc item(s) not measured",
                    report.unchecked_silk_graphics
                ));
            }
            if report.unread_tracks > 0 {
                unsupported.push(format!(
                    "track_read: {} arc track(s) or segment(s) could not be read and were not measured",
                    report.unread_tracks
                ));
            }
            if report.approximated_pads > 0 {
                unsupported.push(format!(
                    "pad_shape: {} custom or trapezoid pad(s) measured by their bounding box, not their exact outline",
                    report.approximated_pads
                ));
            }
            unsupported.extend(
                report.unchecked_rules.iter().map(|rule| {
                    format!("{rule}: {} publishes no figure, rule not run", profile.name)
                }),
            );
            let findings = report
                .findings
                .iter()
                .map(|f| {
                    format!(
                        "{:?} [{}] at ({:.3}, {:.3}) mm: {}",
                        f.severity, f.rule, f.at_mm.0, f.at_mm.1, f.message
                    )
                })
                .collect();
            // Findings only decide the release when the gate is on.
            evidence = evidence
                .with_unsupported(unsupported)
                .with_findings(findings)
                .with_advisory(!gate);
            if !detail.is_empty() {
                evidence.detail = Some(detail);
            }
            (evidence, Some(report))
        }
    }
}

/// Write `evidence.json` beside an export: the design-state hash, the tool
/// version, and the gates this run established, so `synth check --evidence`
/// can tell later whether the export still describes the design.
///
/// Best effort: an export is not failed because its evidence could not be
/// recorded, but it says so.
fn write_export_evidence(
    input: &Path,
    registry: Option<&Path>,
    out_dir: &Path,
    routing: &synth_router::RouteReport,
    signal_integrity: &[synth_drc::Violation],
    native: &[NativeCheckEvidence],
) {
    use synth_diagnostics::Gate;
    let (hash, empty) = match synth_mcp::evidence::design_hash_of(input, registry) {
        Ok(found) => found,
        Err(e) => {
            warn!("evidence.json not written: {e}");
            return;
        }
    };
    let mut gates = Vec::new();
    if empty {
        gates.push(Gate::empty(
            "design",
            "the design has no components or nets",
        ));
    }
    gates.extend(synth_mcp::tools::route_gates(
        routing,
        Some(signal_integrity),
    ));
    for evidence in native {
        let name = format!("native.{}", evidence.stage);
        let detail = evidence
            .detail
            .clone()
            .unwrap_or_else(|| format!("{} via {}", evidence.stage, evidence.tool));
        gates.push(match (evidence.status, evidence.advisory) {
            (NativeCheckStatus::Pass, _) => Gate::pass(name),
            (_, true) => Gate::warn(name, format!("advisory: {detail}")),
            (NativeCheckStatus::Fail, false) => Gate::fail(name, detail),
            (NativeCheckStatus::Unknown, false) => Gate::blocked(name, detail),
        });
    }
    let report = synth_diagnostics::GateReport::new(gates);
    let evidence = synth_mcp::evidence::Evidence::new(&hash, &report);
    let path = out_dir.join(synth_mcp::evidence::EVIDENCE_FILE);
    match serde_json::to_vec_pretty(&evidence) {
        Ok(bytes) => match replace_evidence(&path, &bytes) {
            Ok(()) => info!("wrote {} (verdict {})", path.display(), report.verdict),
            Err(e) => warn!("evidence.json not written: {e}"),
        },
        Err(e) => warn!("evidence.json not written: {e}"),
    }
}

/// Replace a previously written `evidence.json`.
///
/// A stale verdict must not survive a failed export: remove the old file
/// before writing, and write atomically so an interrupted export cannot leave
/// a half-written one.
fn replace_evidence(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    synth_mcp::outcome::atomic_write(path, bytes)
}

fn write_verification_report(
    path: &Path,
    input: &Path,
    native: &[synth_diagnostics::NativeCheckEvidence],
) -> anyhow::Result<()> {
    // An advisory stage is recorded but does not decide readiness.
    let release_ready = native
        .iter()
        .filter(|e| !e.advisory)
        .all(synth_diagnostics::NativeCheckEvidence::is_trusted);
    let report = serde_json::json!({
        "schema_version": "synth.verification.v1",
        "input": input.display().to_string(),
        "release_ready": release_ready,
        "stages": native,
    });
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(&report)?)?;
    Ok(())
}

/// Everything the CLI can configure about a routing run.
///
/// Collected in one place so the CLI's flags, the MCP tool arguments, and
/// the adapters read the same settings, and so the settings that reach the
/// report are exactly the ones the run record claims were applied.
#[derive(Debug, Clone, PartialEq)]
struct RouterOptions {
    freerouting_jar: Option<PathBuf>,
    freerouting_java: Option<PathBuf>,
    fastroute_binary: Option<PathBuf>,
    oxitrace_binary: Option<PathBuf>,
    tau_binary: Option<PathBuf>,
    tau_span_vias: Option<PathBuf>,
    trouting_repo: Option<PathBuf>,
    trouting_python: Option<PathBuf>,
    pcb_router_binary: Option<PathBuf>,
    pcb_router_python: Option<PathBuf>,
    kicad_routing_tools_repo: Option<PathBuf>,
    kicad_routing_tools_python: Option<PathBuf>,
    escalation: KrtEscalation,
    fab_tier: KrtFabTier,
    fab_overrides: Option<PathBuf>,
    same_net_pad_clearance: f64,
    via_cost: Option<u32>,
    allow_via_in_pad: bool,
    /// One KRT pass for congestion diagnosis, never a fabrication-ready
    /// route. Forwarded to `KiCadRoutingToolsOptions::fast`.
    krt_fast: bool,
    fine_pitch_return_via_advisory: bool,
    /// Wall-clock budget for the whole external run.
    timeout_secs: u64,
    synthesized_pads: SynthesizedPads,
}

/// What routing does when a part has no real footprint and gets guessed pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SynthesizedPads {
    /// Route a preview and warn.
    Preview,
    /// Stop before routing. `synth route` asks for this unless `--force`.
    Refuse,
}

impl RouterOptions {
    /// Apply an explicit wall-clock override.
    ///
    /// A zero or absent flag keeps the default rather than meaning "no
    /// budget", which would kill every run instantly.
    fn with_timeout(mut self, secs: Option<u64>) -> Self {
        if let Some(secs) = secs.filter(|s| *s > 0) {
            self.timeout_secs = secs;
        }
        self
    }
}

#[allow(clippy::fn_params_excessive_bools)]
fn router_options(
    _router: ExternalRouter,
    freerouting_jar: Option<&Path>,
    freerouting_java: Option<&Path>,
    fastroute_binary: Option<&Path>,
    oxitrace_binary: Option<&Path>,
    tau_binary: Option<&Path>,
    trouting_repo: Option<&Path>,
    trouting_python: Option<&Path>,
    pcb_router_binary: Option<&Path>,
    pcb_router_python: Option<&Path>,
    kicad_routing_tools_repo: Option<&Path>,
    kicad_routing_tools_python: Option<&Path>,
    escalation: KrtEscalation,
    fab_tier: KrtFabTier,
    fab_overrides: Option<&Path>,
    same_net_pad_clearance: f64,
    via_cost: Option<u32>,
    allow_via_in_pad: bool,
    krt_fast: bool,
    fine_pitch_advisory: bool,
) -> RouterOptions {
    RouterOptions {
        freerouting_jar: freerouting_jar.map(Path::to_path_buf),
        freerouting_java: freerouting_java.map(Path::to_path_buf),
        fastroute_binary: fastroute_binary.map(Path::to_path_buf),
        oxitrace_binary: oxitrace_binary.map(Path::to_path_buf),
        tau_binary: tau_binary.map(Path::to_path_buf),
        tau_span_vias: None,
        trouting_repo: trouting_repo.map(Path::to_path_buf),
        trouting_python: trouting_python.map(Path::to_path_buf),
        pcb_router_binary: pcb_router_binary.map(Path::to_path_buf),
        pcb_router_python: pcb_router_python.map(Path::to_path_buf),
        kicad_routing_tools_repo: kicad_routing_tools_repo.map(Path::to_path_buf),
        kicad_routing_tools_python: kicad_routing_tools_python.map(Path::to_path_buf),
        escalation,
        fab_tier,
        fab_overrides: fab_overrides.map(Path::to_path_buf),
        same_net_pad_clearance,
        via_cost,
        allow_via_in_pad,
        krt_fast,
        fine_pitch_return_via_advisory: fine_pitch_advisory,
        timeout_secs: default_router_timeout_secs(),
        synthesized_pads: SynthesizedPads::Preview,
    }
}

/// Whether the export needs an engine: some net joins two pins, and the design
/// brings no copper of its own.
fn needs_router(board: &synth_ir::Board, input: &Path) -> bool {
    board.nets.iter().any(|net| net.endpoints.len() > 1)
        && !synth_kicad::copper::sidecar_path_for(input).is_file()
}

/// Whether a routing report says the engine could not run. Another board size
/// changes nothing then.
fn router_missing(report: &serde_json::Value) -> bool {
    report["state"] == synth_router::RouteState::RouterUnavailable.as_str()
}

/// Overlay the CLI's tool-location flags on the locations a request read
/// from the environment. A flag that was not passed leaves the environment's
/// value in place.
fn apply_tool_flags(tools: &mut synth_router::ToolPaths, options: &RouterOptions) {
    let overlay = |slot: &mut Option<PathBuf>, flag: &Option<PathBuf>| {
        if flag.is_some() {
            slot.clone_from(flag);
        }
    };
    overlay(&mut tools.freerouting_jar, &options.freerouting_jar);
    overlay(&mut tools.freerouting_java, &options.freerouting_java);
    overlay(&mut tools.fastroute_bin, &options.fastroute_binary);
    overlay(&mut tools.oxitrace_bin, &options.oxitrace_binary);
    overlay(&mut tools.tau_bin, &options.tau_binary);
    overlay(&mut tools.trouting_repo, &options.trouting_repo);
    overlay(&mut tools.trouting_python, &options.trouting_python);
    overlay(&mut tools.pcb_router_bin, &options.pcb_router_binary);
    overlay(&mut tools.pcb_router_python, &options.pcb_router_python);
    overlay(&mut tools.krt_repo, &options.kicad_routing_tools_repo);
    overlay(&mut tools.krt_python, &options.kicad_routing_tools_python);
}

fn default_router_timeout_secs() -> u64 {
    std::env::var("SYNTH_ROUTER_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|s| *s > 0)
        .unwrap_or_else(|| synth_router::RouterLimits::default().wall_clock.as_secs())
}

/// Build the adapter request for a board that has just been exported.
///
/// The exported PCB is preserved as the baseline before the router is
/// started, so a failed or partial run still leaves a reviewable board
/// behind rather than nothing.
fn build_route_request(
    board: &synth_ir::Board,
    result: &synth_kicad::ExportResult,
    engine: synth_router::RouterEngine,
    options: &RouterOptions,
    routing_order: &[String],
) -> anyhow::Result<synth_router::RouteRequest> {
    let stem = result
        .pcb_path
        .file_stem()
        .map_or_else(|| "board".to_string(), |s| s.to_string_lossy().into_owned());
    let mut request = synth_router::RouteRequest::new(&result.pcb_path, &result.out_dir, engine);
    request.stem = stem;
    request.limits = synth_router::RouterLimits::default().with_wall_clock(options.timeout_secs);
    request.kicad_routing_tools.escalation = synth_router::KrtEscalation::from(options.escalation);
    request.kicad_routing_tools.fab_tier = options.fab_tier.as_str().to_string();
    request.kicad_routing_tools.same_net_pad_clearance_mm = options.same_net_pad_clearance;
    request.kicad_routing_tools.via_cost = options.via_cost;
    request.kicad_routing_tools.fast = options.krt_fast;
    request.policy.allow_via_in_pad = options.allow_via_in_pad;
    request.use_board_escapes(board);
    request.use_board_overrides(board);
    request.use_board_layer_pins(board);
    request.use_board_diff_pairs(board);
    request.routing_rules = Some(synth_router::RoutingRules::for_board(board));
    if let Some(path) = &options.tau_span_vias {
        anyhow::ensure!(
            engine == synth_router::RouterEngine::Tau,
            "--tau-span-vias requires --router tau"
        );
        let text = std::fs::read(path)
            .map_err(|e| anyhow::anyhow!("--tau-span-vias {}: {e}", path.display()))?;
        request.tau_span_vias = Some(serde_json::from_slice(&text).map_err(|e| {
            anyhow::anyhow!(
                "--tau-span-vias {} is not a span schedule: {e}",
                path.display()
            )
        })?);
    }
    request.use_board_floor(board);
    // After the floor, so the capability is read from the profile this board
    // actually names.
    //
    // This is the only place an unmet requirement surfaces on these paths.
    // `synth route` and `synth drc` reach here without running ERC —
    // `route_design` writes parse and lower diagnostics only — so
    // E-SYNTH-PROCESS-002 is not guaranteed upstream. `export-kicad` does run
    // ERC and already refuses there; these two did not.
    //
    // It has to refuse rather than warn. The geometry gate downstream only
    // rejects a via that actually lands in a pad, so a board declaring
    // `requires via_in_pad` against a tier that cannot fill one would route
    // and be reported fabrication-ready whenever the router happened not to
    // need the process — the requirement granted by luck. A declared process
    // the named profile does not offer is a statement about the panel, and no
    // routing outcome can satisfy it.
    //
    // An operator who passed `--krt-allow-via-in-pad` has promised the panel
    // themselves, so the run proceeds on that promise and keeps the warning:
    // the requirement is still unmet by the profile, which is what the
    // capability reports either way.
    let unmet = request.use_board_process_requirements(board);
    if !unmet.is_empty() {
        let named = unmet
            .iter()
            .map(|r| r.as_source())
            .collect::<Vec<_>>()
            .join("`, `");
        if request.policy.allow_via_in_pad {
            warn!(
                "board requires `{named}`, which profile `{}` does not offer; \
                 proceeding on the operator override [E-SYNTH-PROCESS-002]",
                request.profile_name
            );
        } else {
            anyhow::bail!(
                "board requires `{named}`, which profile `{}` does not offer \
                 [E-SYNTH-PROCESS-002]. Name a manufacturer profile whose process \
                 offers it, drop the requirement, or pass --krt-allow-via-in-pad to \
                 route on your own promise about the panel.",
                request.profile_name
            );
        }
    }
    request.input_hash = sha256_file(&result.pcb_path)?;
    request
        .kicad_routing_tools
        .fab_overrides
        .clone_from(&options.fab_overrides);
    // The request read the environment when it was built; an explicit flag
    // overrides that reading on this request only.
    apply_tool_flags(&mut request.tools, options);
    request.routing_order = routing_order.to_vec();
    request.ground_nets = synth_drc::ground_net_names(board);
    request.return_via_critical_nets = Some(synth_drc::return_path_critical_net_names(board));
    request.return_via_medium_nets = synth_drc::return_path_medium_net_names(board);
    request.fine_pitch_return_via_advisory = options.fine_pitch_return_via_advisory;
    request.preserve_baseline()?;
    Ok(request)
}

fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let bytes = std::fs::read(path)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", path.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Hex-encode a SHA-256 digest. `Sha256::digest` returns a byte array that does
/// not implement `LowerHex`, so the hex has to be written byte by byte.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Lower-is-better route-quality key for a placement candidate; the shape
/// [`synth_router::RouteReport::layout_cost`] returns.
type CandidateCost = (u8, usize, usize, usize, u64);

/// Choose among the export's candidate placements by actually routing each.
///
/// Returns `None` — "keep the export's own choice" — when there is nothing to
/// gain (fewer than two candidates) or when the engine is unavailable, so the
/// opt-in flag never turns an otherwise-valid export into a failure. Each
/// candidate is exported into its own scratch directory and routed with the
/// selected engine; the winner is the one with the lowest
/// [`synth_router::RouteReport::layout_cost`], ties broken toward the earlier
/// candidate so the choice is deterministic.
fn select_placement_for_routing(
    board: &synth_ir::Board,
    sidecars: &synth_kicad::Sidecars,
    engine: ExternalRouter,
    options: &RouterOptions,
    best_of: bool,
    budget: &mut synth_router::search_budget::SearchBudget,
) -> anyhow::Result<Option<(synth_place::Placement, Vec<String>)>> {
    let candidates = synth_kicad::placement_candidates(board, sidecars)
        .map_err(|e| anyhow::anyhow!("could not enumerate placement candidates: {e}"))?;
    if candidates.len() < 2 {
        return Ok(None);
    }
    info!(
        "placement feedback: routing {} candidate placements to choose between them, within {} s",
        candidates.len(),
        budget.total().as_secs()
    );

    // A run is never given longer than the router's own timeout.
    let requested = std::time::Duration::from_secs(options.timeout_secs);
    let Some(search) = synth_router::search_budget::route_candidates(
        &candidates,
        budget,
        requested,
        |candidate, index, clock| {
            let (cost, report) = match evaluate_candidate(
                board, sidecars, engine, options, best_of, candidate, index, clock,
            )? {
                CliAttempt::Routed(cost, report) => (cost, report),
                CliAttempt::NoTime => {
                    info!("placement feedback: candidate {index} used its time preparing; skipped");
                    return Ok::<_, anyhow::Error>(synth_router::search_budget::Attempt::NoTime);
                }
                CliAttempt::EngineUnavailable => {
                    warn!(
                        "placement feedback: {} is unavailable; keeping the export's own placement",
                        engine.as_str()
                    );
                    return Ok(synth_router::search_budget::Attempt::EngineUnavailable);
                }
            };
            info!(
                "placement feedback: candidate {index} -> {} (open nets {}, blocking {}, vias {}, \
                 segments {})",
                report.state.as_str(),
                report.statistics.open_nets,
                cost.2,
                report.statistics.vias,
                report.statistics.segments,
            );
            Ok(synth_router::search_budget::Attempt::Routed(
                synth_router::search_budget::Evaluated {
                    cost,
                    order: report.recommended_routing_order.clone(),
                },
            ))
        },
    )?
    else {
        return Ok(None);
    };
    if search.cut_short {
        info!(
            "placement feedback: the {} s budget ended the search after {} of {} candidates; \
             keeping the best found",
            budget.total().as_secs(),
            search.routed,
            search.total
        );
    }
    let mut best = search.best;

    // Hardest-net grouping: the winner named the nets the router struggled
    // with. Ask for one more placement that pulls each such net's parts toward
    // the component carrying most of its pins, and keep it if it routes better.
    // It is one more routing run, so it gets what is left of the budget, or is
    // skipped.
    if let Some((best_cost, _, order)) = best.clone()
        && !order.is_empty()
    {
        let hints = synth_place::hard_net_proximity_hints(board, &order);
        if !hints.is_empty() {
            let Some(limit) = budget.candidate_limit(requested) else {
                info!("placement feedback: no budget left for the hardest-net grouping run");
                return Ok(best.map(|(_, placement, order)| (placement, order)));
            };
            let hinted = synth_place::with_hard_net_hints(board, &hints);
            if let Ok(grouped) = synth_kicad::placement_candidates(&hinted, sidecars)
                && let Some(candidate) = grouped.into_iter().next()
            {
                let began = std::time::Instant::now();
                let evaluated = evaluate_candidate(
                    board,
                    sidecars,
                    engine,
                    options,
                    best_of,
                    &candidate,
                    usize::MAX,
                    budget.run_clock(limit),
                )?;
                budget.note_run(began.elapsed());
                if matches!(evaluated, CliAttempt::NoTime) {
                    info!(
                        "placement feedback: the hardest-net grouping run used its time preparing; skipped"
                    );
                }
                if let CliAttempt::Routed(cost, report) = evaluated {
                    info!(
                        "placement feedback: hardest-net grouping -> {cost:?} \
                                 (was {best_cost:?})"
                    );
                    if cost < best_cost {
                        // Keep the grouped placement's own advice, not the
                        // earlier candidate's: the routing order is
                        // calculated per-placement, so the two are not
                        // interchangeable.
                        best = Some((cost, candidate, report.recommended_routing_order.clone()));
                    }
                }
            }
        }
    }

    if let Some((_, _, order)) = &best
        && !order.is_empty()
    {
        info!(
            "placement feedback: hardest nets first on a retry: {}",
            order.join(", ")
        );
    }
    Ok(best.map(|(_, placement, order)| (placement, order)))
}

/// Delete the files a rejected route left behind, so the fallback's output
/// directory never holds a route that was not shipped. The baseline is the
/// un-routed export the fallback overwrites, so it stays.
fn discard_routed_artifacts(artifacts: &synth_router::result::RouteArtifacts) {
    let routed = [
        &artifacts.candidate,
        &artifacts.delivered,
        &artifacts.session_log,
        &artifacts.ses,
        &artifacts.router_report,
        &artifacts.connectivity_report,
        &artifacts.drc_report,
    ];
    for path in routed.into_iter().flatten() {
        if *path != artifacts.baseline {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GateAction {
    Keep,
    RetryDefault,
    DefaultUnrouted,
}

fn replace_gate_action(router_unavailable: bool, clean: bool) -> GateAction {
    if router_unavailable {
        GateAction::DefaultUnrouted
    } else if clean {
        GateAction::Keep
    } else {
        GateAction::RetryDefault
    }
}

/// The experiment's routing gate: the router delivered copper, no net is open
/// and KiCad's DRC found no error and no unconnected pad.
///
/// The Synth return-via rule is advisory here: the default placement carries
/// the same finding on these boards, and the experiment's META gate is the
/// KiCad DRC counts, not the release gate. A missing DRC result fails closed.
fn replace_route_is_clean(report: &synth_router::RouteReport) -> bool {
    matches!(
        report.state,
        synth_router::RouteState::Routed | synth_router::RouteState::ReviewRequired
    ) && route_counts_are_clean(
        report.statistics.open_nets,
        report
            .validation
            .as_ref()
            .and_then(|validation| validation.kicad_drc.as_ref()),
    )
}

fn route_counts_are_clean(open_nets: usize, drc: Option<&synth_router::result::DrcCounts>) -> bool {
    open_nets == 0 && drc.is_some_and(|drc| drc.errors == 0 && drc.unconnected == 0)
}

/// How one candidate's routing ended, with the report the caller prints from.
enum CliAttempt {
    Routed(CandidateCost, Box<synth_router::RouteReport>),
    EngineUnavailable,
    NoTime,
}

/// Export `candidate` to a scratch directory and route it under `clock`,
/// returning the route cost and report, or saying that the engine is
/// unavailable or that the export left no time to route.
fn evaluate_candidate(
    board: &synth_ir::Board,
    sidecars: &synth_kicad::Sidecars,
    engine: ExternalRouter,
    options: &RouterOptions,
    best_of: bool,
    candidate: &synth_place::Placement,
    index: usize,
    clock: synth_router::search_budget::RunClock,
) -> anyhow::Result<CliAttempt> {
    // The clock started before this export, so the router gets what the export
    // left of the run's limit, and is not started when too little is left.
    let scratch =
        std::env::temp_dir().join(format!("synth-place-route-{}-{index}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    let result = synth_kicad::export_with_placement(board, &scratch, sidecars, candidate, false)
        .map_err(|e| anyhow::anyhow!("candidate export failed: {e}"))?;
    let Some(router_secs) = clock.router_timeout_secs() else {
        let _ = std::fs::remove_dir_all(&scratch);
        return Ok(CliAttempt::NoTime);
    };
    let capped = options.clone().with_timeout(Some(router_secs));
    let request = build_route_request(board, &result, engine.into(), &capped, &[])?;
    // Best-of-N per candidate when asked: the winner is the best engine's
    // attempt, judged by the same independent checks.
    let report = if best_of {
        synth_router::route_best_of(&request, &synth_router::RouterEngine::portfolio())
            .report()
            .clone()
    } else {
        synth_router::route(&request)
    };
    let _ = std::fs::remove_dir_all(&scratch);
    if report.state == synth_router::RouteState::RouterUnavailable {
        return Ok(CliAttempt::EngineUnavailable);
    }
    Ok(CliAttempt::Routed(report.layout_cost(), Box::new(report)))
}

/// Synth's rule engine run on the **routed** board, read back from disk.
///
/// The impedance, crosstalk, skew, ampacity, IR-drop, net-length and
/// return-path rules all read routed copper; running them on the placement
/// (the empty-routing path) can never see it. This reads the board the router
/// produced back into [`synth_pcb::Routing`] and checks it against the same
/// placement the export wrote, so the release gate actually evaluates the
/// physics on the copper, not only on the intent.
fn synth_drc_on_routed(
    board: &synth_ir::Board,
    pcb_path: &Path,
    profile: &synth_drc::ManufacturerProfile,
) -> Vec<synth_drc::Violation> {
    // A board that cannot be read must not look clean: the gate cannot tell
    // "checked, nothing found" from "never checked" if the failure is
    // swallowed. Report it as a blocking finding so it downgrades the manifest
    // and stops the export, exactly as a real violation would.
    let text = match std::fs::read_to_string(pcb_path) {
        Ok(text) => text,
        Err(error) => {
            return vec![synth_drc::unreadable_routed_board(
                pcb_path,
                &error.to_string(),
            )];
        }
    };
    let routed = match synth_router::pcb_read::PcbBoard::parse(&text) {
        Ok(routed) => routed,
        Err(error) => {
            return vec![synth_drc::unreadable_routed_board(
                pcb_path,
                &error.to_string(),
            )];
        }
    };
    let routing = routing_from_routed(board, &routed);
    let stackup = synth_drc::channels::stackup_from_kicad(&routed);
    let mut violations =
        synth_drc::check_signal_integrity(board, &routing, profile, stackup.as_ref());
    // Voltage-aware clearance reads zones, inner layers and hole walls, which
    // only the board file has.
    violations.extend(synth_drc::voltage_clearance::check_voltage_clearance(
        board, &routed, profile,
    ));
    // Reference-plane continuity reads the poured copper, which only the board
    // file has; a plane layer beside each signal is what it measures.
    let plane = synth_drc::plane_split::check_plane_split(board, &routed);
    for note in plane.notes {
        info!("{note}");
    }
    violations.extend(plane.violations);
    let relief = synth_drc::thermal_relief::check_thermal_reliefs(board, &routed);
    for note in relief.notes {
        info!("{note}");
    }
    violations.extend(relief.violations);
    // A switching node drawn as a copper area is only visible in the board file.
    violations.extend(synth_drc::power_layout::check_switch_nodes(board, &routed));
    violations.extend(synth_drc::power_layout::check_pairs_near_inductors(
        board, &routed,
    ));
    violations.extend(synth_drc::routing_habits::check_signals_under_converters(
        board, &routed,
    ));
    violations.extend(synth_drc::routing_habits::check_converter_ground_pins(
        board, &routed,
    ));
    violations.extend(synth_drc::routing_habits::check_protection_stubs(
        board, &routed,
    ));
    violations
}

/// Convert a board read back from disk into the copper IR the DRC rules read.
///
/// Nets are matched by name (the file carries names, the IR carries ids), and
/// a segment or via whose net does not resolve is skipped rather than
/// mis-attributed.
fn routing_from_routed(
    board: &synth_ir::Board,
    routed: &synth_router::pcb_read::PcbBoard,
) -> synth_pcb::Routing {
    let net_of = |code: Option<u32>| -> Option<synth_ir::NetId> {
        let name = routed.nets.get(&code?)?;
        board
            .nets
            .iter()
            .find(|net| net.name == *name)
            .map(|net| net.id)
    };
    let segments = routed
        .segments
        .iter()
        .filter_map(|segment| {
            Some(synth_pcb::Segment {
                net: net_of(segment.net)?,
                layer: pcb_layer(&segment.layer),
                start: synth_geometry::Point::new(segment.start.x_nm, segment.start.y_nm),
                end: synth_geometry::Point::new(segment.end.x_nm, segment.end.y_nm),
                width_nm: segment.width_nm,
            })
        })
        .collect();
    let vias = routed
        .vias
        .iter()
        .filter_map(|via| {
            Some(synth_pcb::Via {
                net: net_of(via.net)?,
                at: synth_geometry::Point::new(via.at.x_nm, via.at.y_nm),
                drill_nm: via.drill_nm,
                pad_diameter_nm: via.size_nm,
            })
        })
        .collect();
    synth_pcb::Routing {
        segments,
        vias,
        ..synth_pcb::Routing::default()
    }
}

/// Map a KiCad copper layer name back to the IR layer identity. Every copper
/// layer Synth writes, In5/In6 included: an unknown name was read as the top
/// layer, which put an 8-layer board's In5/In6 tracks on F.Cu.
fn pcb_layer(name: &str) -> synth_geometry::Layer {
    synth_geometry::Layer::from_name(name).unwrap_or(synth_geometry::Layer::Top)
}

/// Run the external router and report the outcome to the operator.
///
/// The returned report is the same document every other surface reads, so
/// the router identity and terminal state the CLI prints cannot drift from
/// what the run record says.
fn route_externally(
    board: &synth_ir::Board,
    result: &synth_kicad::ExportResult,
    input: &Path,
    engine: ExternalRouter,
    options: &RouterOptions,
    engines: Engines,
    routing_order: &[String],
) -> anyhow::Result<synth_router::RouteReport> {
    let mut request = build_route_request(board, result, engine.into(), options, &[])?;
    // Hardest-net order: an explicit order (the placement loop's winner) wins;
    // otherwise fall back to the best prior attempt on this exact board. Set on
    // the request so a retry actually starts from it, rather than only printing
    // it and routing the same way as before.
    let outcomes_dir = synth_router::outcomes::configured_dir();
    request.routing_order = if routing_order.is_empty() {
        outcomes_dir
            .as_deref()
            .and_then(|dir| synth_router::outcomes::best_known_order(dir, &request.input_hash))
            .unwrap_or_default()
    } else {
        routing_order.to_vec()
    };
    info!(
        "routing {} with {}",
        request.router_input_path().display(),
        match engines {
            Engines::One => engine.as_str().to_string(),
            Engines::BestOf => "every eligible installed engine".to_string(),
            Engines::FirstRouted(order) => order
                .iter()
                .map(|engine| engine.as_str())
                .collect::<Vec<_>>()
                .join(", then "),
        }
    );
    if !request.routing_order.is_empty() {
        info!(
            "reserving routes for the hardest nets first: {}",
            request.routing_order.join(", ")
        );
    }
    let portfolio = match engines {
        Engines::One => None,
        Engines::BestOf => Some(synth_router::route_best_of(
            &request,
            &synth_router::RouterEngine::portfolio(),
        )),
        Engines::FirstRouted(order) => Some(synth_router::route_first_routed(&request, order)),
    };
    let report = if let Some(portfolio) = portfolio {
        let base_out = request.out_dir.clone();
        for attempt in &portfolio.attempts {
            info!("attempt: {}", attempt.summary());
        }
        info!("winner: {}", portfolio.winner.as_str());
        // The winner's artifacts live in its own subdirectory; point the
        // request there so the reports below reference the board that won.
        request.engine = portfolio.winner;
        request.out_dir = base_out.join(portfolio.winner.artifact_tag());
        portfolio.report().clone()
    } else {
        synth_router::route(&request)
    };
    print_route_report(&report);

    if let Some(dir) = &outcomes_dir {
        let record = synth_router::outcomes::OutcomeRecord::from_report(&report);
        let _ = synth_router::outcomes::append(dir, &record);
    }

    if let Some(validation) = &report.validation {
        let _ = synth_router::write_artifact(&request.connectivity_report_path(), validation);
    }

    // Fabricating without a validated route is exactly the outcome the
    // gate exists to prevent, so say why rather than emitting files that
    // look deliverable.
    if !report.is_fabrication_ready() {
        if report.state == synth_router::RouteState::RouterUnavailable {
            error!(
                "{} is not available; the exported board at {} is the \
                 un-routed baseline and is preserved for review.",
                engine.as_str(),
                request.baseline_path().display()
            );
        } else if report
            .failure
            .as_ref()
            .is_some_and(|f| f.reason == synth_router::RouterFailureReason::Unsupported)
        {
            // No copper was produced: the engine refused a constraint it
            // cannot honour. Saying "failed validation" would imply a board
            // exists and was rejected.
            error!(
                "{} cannot honour this routing request; the exported board at {} is the \
                 un-routed baseline and is preserved for review. See {}.",
                engine.as_str(),
                request.baseline_path().display(),
                request.report_path().display()
            );
        } else if report.state == synth_router::RouteState::ValidationFailed {
            error!(
                "the routed board failed independent validation; see {}.",
                request.report_path().display()
            );
        } else {
            warn!(
                "the routed board is review-only — a required check could \
                 not be performed, which is not the same as a clean result. See {}.",
                request.report_path().display()
            );
        }
        info!("(design: {})", input.display());
    }
    Ok(report)
}

/// Validate copper that came with the project instead of routing it.
///
/// An imported project carries `<design>.copper.toml` beside its source. The
/// sidecar's copper is merged into the export and then judged by the same
/// independent checks a routed candidate faces; no engine runs over it. The
/// un-routed export is preserved as the baseline either way.
fn route_imported_copper(
    board: &synth_ir::Board,
    result: &synth_kicad::ExportResult,
    input: &Path,
    engine: ExternalRouter,
    options: &RouterOptions,
) -> anyhow::Result<Option<synth_router::RouteReport>> {
    let sidecar_path = synth_kicad::copper::sidecar_path_for(input);
    if !sidecar_path.is_file() {
        return Ok(None);
    }
    let sidecar = synth_kicad::copper::CopperSidecar::load(&sidecar_path)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let un_routed = std::fs::read_to_string(&result.pcb_path)?;
    let exported_parts: std::collections::BTreeMap<String, String> = board
        .components
        .iter()
        .filter_map(|component| {
            component
                .part
                .as_ref()
                .map(|part| (component.refdes.clone(), part.id.as_str().to_string()))
        })
        .collect();
    let merged = sidecar
        .merge(&un_routed, &exported_parts)
        .map_err(|e| anyhow::anyhow!(e.to_string()))?;
    let request = build_route_request(board, result, engine.into(), options, &[])?;
    request
        .preserve_baseline()
        .map_err(|f| anyhow::anyhow!(f.to_string()))?;
    std::fs::write(&result.pcb_path, &merged.text)?;
    info!(
        "copper sidecar: kept {} of {} item(s), dropped {}",
        merged.report.kept,
        merged.report.kept + merged.report.dropped,
        merged.report.dropped
    );
    let report = synth_router::route_imported(&request);
    print_route_report(&report);
    if !report.is_fabrication_ready() {
        error!(
            "the imported copper failed independent validation; see {}.",
            request.report_path().display()
        );
    }
    Ok(Some(report))
}

/// Print the routing run's verdict.
///
/// This is the command's result, not a log record: it goes to stderr
/// because stdout belongs to the JSON run record, and it is deliberately
/// unfiltered so `-q` cannot suppress the verdict.
fn print_route_report(report: &synth_router::RouteReport) {
    eprintln!("{}", report.summary());
    if let Some(provenance) = Some(&report.provenance) {
        if let Some(version) = &provenance.engine_version {
            eprintln!("  router version: {version}");
        }
        if let Some(runtime) = &provenance.runtime_version {
            eprintln!("  runtime: {runtime}");
        }
        eprintln!("  duration: {} ms", provenance.duration_ms);
    }
    for reason in report
        .validation
        .as_ref()
        .map_or_default(|v| v.blocking_reasons.clone())
    {
        eprintln!("  blocking: {reason}");
    }
    for check in report
        .validation
        .as_ref()
        .map_or_default(|v| v.unavailable_checks.clone())
    {
        eprintln!("  not checked: {check}");
    }
    for advisory in report
        .validation
        .as_ref()
        .map_or_default(|v| v.advisories.clone())
    {
        eprintln!("  advisory: {advisory}");
    }
    if let Some(counts) = report.validation.as_ref().and_then(|v| v.kicad_drc) {
        eprintln!(
            "  kicad-cli pcb drc: {} error(s), {} unconnected, {} warning(s)",
            counts.errors, counts.unconnected, counts.warnings
        );
    }
    if let Some(quality_path) = &report.artifacts.quality_report {
        if report.validation.is_some() {
            let quality = synth_router::RouteQuality::from_report(report);
            eprintln!(
                "  quality: {} (connected {}, drc-clean {}, open nets {}, blocking {})",
                if quality.passed { "pass" } else { "fail" },
                quality.fully_connected,
                quality.drc_clean,
                quality.open_nets,
                quality.blocking_reasons.len()
            );
        } else {
            eprintln!("  quality: fail (independent route validation unavailable)");
        }
        eprintln!("  quality report: {}", quality_path.display());
    }
    // Reported before the router is judged, because it explains a failure the
    // router cannot avoid: a fine-pitch package that cannot take a fab-floor
    // via will produce sub-floor vias however well it is routed.
    for escape in &report.escape {
        eprintln!("  escape: {}", escape.summary_line());
        eprintln!("    fix: {}", escape.remediation);
    }
    if !report.recommended_routing_order.is_empty() {
        eprintln!(
            "  retry order: {}  (pass as routing_order to reserve routes for the hardest nets first)",
            report.recommended_routing_order.join(", ")
        );
    }
}

/// Where the run record for a given export lives.
///
/// Derived from the same stem the adapter used, so the manifest points at
/// the file the router actually wrote rather than at a path recomputed
/// here and liable to drift.
fn request_run_record_path(board: &synth_ir::Board, result: &synth_kicad::ExportResult) -> PathBuf {
    result.out_dir.join(format!(
        "{}.routing.json",
        synth_router::sanitize_stem(&board.name)
    ))
}

/// Print the availability of every supported routing engine.
///
/// This is the command's result, not a log record: it goes straight to
/// stderr (stdout is reserved for machine-readable output) and is never
/// filtered, so `-q` cannot hide an answer the operator asked for.
/// `synth routers --setup`: provision the routing engines into the
/// conventional install directory, then report what discovery now sees.
/// This is the out-of-the-box step for binaries installed without a
/// checkout (prebuilt release, `cargo install`, copied binary): the
/// helpers and JAR land where the resolvers already look, with no
/// environment to configure.
fn setup_routers(engine: Option<&str>) -> anyhow::Result<u8> {
    let only = match engine {
        None => None,
        Some(name) => Some(match name {
            "freerouting" => synth_router::RouterEngine::Freerouting,
            "kicad-routing-tools" | "kicadroutingtools" => {
                synth_router::RouterEngine::KiCadRoutingTools
            }
            "fastroute" | "fast-route" => synth_router::RouterEngine::Fastroute,
            "oxitrace" => synth_router::RouterEngine::Oxitrace,
            "trouting" => synth_router::RouterEngine::Trouting,
            "pcb-router" | "pcb_router" => synth_router::RouterEngine::PcbRouter,
            other => anyhow::bail!(
                "unknown engine '{other}'; expected one of freerouting, \
                 kicad-routing-tools, fastroute, oxitrace, trouting, pcb-router"
            ),
        }),
    };
    let tools = synth_router::ToolPaths::from_env();
    let report = synth_router::setup::install_all(&tools, only);
    eprintln!("install directory: {}", report.data_dir);
    for step in &report.steps {
        eprintln!("{:>10}  {} — {}", step.status, step.step, step.detail);
    }
    let failed = report.steps.iter().any(|s| s.status == "failed");
    let code = dump_routers(false)?;
    Ok(if failed { 1 } else { code })
}

fn dump_routers(pretty: bool) -> anyhow::Result<u8> {
    let out_dir = std::env::temp_dir().join(format!("synth-routers-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).map_err(|e| anyhow::anyhow!("{e}"))?;
    let capabilities = synth_router::capability::discover_all_in_out_dir(&out_dir);
    let _ = std::fs::remove_dir_all(&out_dir);

    if pretty {
        eprintln!("{}", serde_json::to_string_pretty(&capabilities)?);
    } else {
        eprintln!("{}", serde_json::to_string(&capabilities)?);
    }
    for capability in &capabilities {
        match (&capability.version, capability.available) {
            (Some(version), true) => eprintln!(
                "{}: available ({} on {})",
                capability.engine,
                version,
                capability
                    .runtime_version
                    .as_deref()
                    .unwrap_or("unknown runtime")
            ),
            (_, true) => eprintln!("{}: available (version unrecorded)", capability.engine),
            (_, false) => {
                eprintln!("{}: unavailable", capability.engine);
                if let Some(detail) = &capability.detail {
                    eprintln!("  {detail}");
                }
                if let Some(failure) = capability.failure() {
                    eprintln!("  fix: {}", failure.remediation);
                }
            }
        }
    }
    Ok(EXIT_SUCCESS)
}

struct Collected {
    source: String,
    file: String,
    imported_spans: Vec<(String, synth_diagnostics::Span)>,
    /// The first this many `diagnostics` come from parsing the root file alone,
    /// so their offsets are in the root's coordinates by construction.
    root_parse_count: usize,
    diagnostics: Vec<synth_diagnostics::Diagnostic>,
}

fn collect_diagnostics(input: &Path, registry_dir: Option<&Path>) -> anyhow::Result<Collected> {
    let source = std::fs::read_to_string(input)
        .map_err(|e| anyhow::anyhow!("could not read {}: {e}", input.display()))?;
    let file = input.to_string_lossy().into_owned();
    let parse = synth_parser::parse(&source, file.clone());
    let mut diagnostics = parse.diagnostics;
    let root_parse_count = diagnostics.len();
    let mut imported_spans = Vec::new();
    if let Some(ast) = parse.ast.as_ref() {
        let import_root = input
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
        let loader = synth_ir::FsImportLoader { root: import_root };
        let resolved = synth_ir::resolve_imports(ast, &loader, &file);
        imported_spans = resolved.imported_spans;
        diagnostics.extend(resolved.diagnostics);
        let registry = load_registry(registry_dir)?;
        let lowered = synth_ir::lower(&resolved.program, &registry, &file);
        diagnostics.extend(lowered.diagnostics);
        if let Some(board) = lowered.board.as_ref() {
            diagnostics.extend(synth_validate::run_erc(board, &file));
        }
    }
    Ok(Collected {
        source,
        file,
        imported_spans,
        root_parse_count,
        diagnostics,
    })
}

/// Which file a patch's byte offsets belong to.
enum PatchOwner<'a> {
    /// The file `synth fix` was asked to rewrite.
    ThisFile,
    /// A known other file (an import, or a diagnostic that named one).
    Other(&'a str),
    /// A diagnostic with no location: ownership cannot be proven.
    Unknown,
}

/// The file a patch's byte offsets belong to, for a diagnostic that did not come
/// from parsing the root file itself (those are always the root's). Lowering and
/// ERC diagnostics on an imported statement carry the root's file id, so the
/// span has to decide, and a root offset that falls inside an imported
/// statement's range is refused: that errs towards not editing, never towards
/// editing the wrong file. Patches are total functions on
/// their own file's bytes (see [`synth_diagnostics::Patch`]); applying an
/// imported file's patch to the root rewrote `board "main"` into
/// `board "m}ain"` and reported success (BUG-009).
fn patch_owner<'a>(
    d: &'a synth_diagnostics::Diagnostic,
    p: &synth_diagnostics::Patch,
    file: &str,
    imported_spans: &'a [(String, synth_diagnostics::Span)],
) -> PatchOwner<'a> {
    let Some(location) = d.location.as_ref() else {
        return PatchOwner::Unknown;
    };
    if location.file != file {
        return PatchOwner::Other(location.file.as_str());
    }
    // Lowering and ERC anchor their diagnostics to the root id even when the
    // statement came from an import, so the span itself has to name the file.
    let anchor = diag_patch_anchor_offset(d, p);
    imported_spans
        .iter()
        .find(|(_, span)| span.byte_start <= anchor && anchor <= span.byte_end)
        .map_or(PatchOwner::ThisFile, |(owner, _)| {
            PatchOwner::Other(owner.as_str())
        })
}

/// Apply every diagnostic's top-confidence patch to `input`. Patches
/// are applied in reverse byte order so earlier patches do not shift
/// later byte offsets. A patch whose offsets belong to an imported file
/// is refused and the owning file named: source is never rewritten from
/// another file's coordinates (BUG-009). A refusal exits non-zero;
/// otherwise the run exits 0 so agents can loop until `validate` is clean.
fn fix(input: &Path, registry_dir: Option<&Path>, smt: bool, dry_run: bool) -> anyhow::Result<u8> {
    let Collected {
        source,
        file,
        imported_spans,
        root_parse_count,
        diagnostics,
    } = collect_diagnostics(input, registry_dir)?;

    let all_patches: Vec<(
        bool,
        &synth_diagnostics::Diagnostic,
        synth_diagnostics::Patch,
    )> = diagnostics
        .iter()
        .enumerate()
        .filter_map(|(index, d)| {
            let from_root_parse = index < root_parse_count;
            if smt
                && let Some(smt_patch) = d
                    .suggested_fixes
                    .iter()
                    .find(|p| matches!(p.kind, synth_diagnostics::PatchKind::SolveSmt { .. }))
            {
                return Some((from_root_parse, d, smt_patch.clone()));
            }
            d.suggested_fixes
                .first()
                .cloned()
                .map(|p| (from_root_parse, d, p))
        })
        .collect();

    let mut refused: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    let mut refused_unlocated = 0_usize;
    let mut diag_patches = Vec::new();
    for (from_root_parse, diag, patch) in all_patches {
        let owner = if from_root_parse {
            PatchOwner::ThisFile
        } else {
            patch_owner(diag, &patch, &file, &imported_spans)
        };
        match owner {
            PatchOwner::ThisFile => diag_patches.push((diag, patch)),
            PatchOwner::Other(owner) => *refused.entry(owner).or_default() += 1,
            PatchOwner::Unknown => refused_unlocated += 1,
        }
    }
    for (owner, count) in &refused {
        warn!(
            "synth fix: refusing {count} patch(es) owned by {owner}: those byte offsets address \
             {owner}, not {file}; run `synth fix` on {owner} instead"
        );
    }
    if refused_unlocated > 0 {
        warn!(
            "synth fix: refusing {refused_unlocated} patch(es) whose diagnostic names no file, so \
             the bytes they edit cannot be identified"
        );
    }
    let refused_total = refused.values().sum::<usize>() + refused_unlocated;

    if diag_patches.is_empty() && refused_total == 0 {
        info!(
            "synth fix: no machine-applicable patches in {} diagnostics",
            diagnostics.len()
        );
        if dry_run {
            print!("{source}");
        }
        return Ok(EXIT_SUCCESS);
    }

    // Reverse byte order so applying earlier patches doesn't shift
    // later byte offsets.
    diag_patches.sort_by_key(|(d, p)| std::cmp::Reverse(diag_patch_anchor_offset(d, p)));
    synth_diagnostics::rename_colliding_parts(&source, diag_patches.iter_mut().map(|(_, p)| p));

    let mut current = source.clone();
    let mut applied = 0_usize;
    let mut skipped = refused_total;
    for (_diag, patch) in &diag_patches {
        let res = match &patch.kind {
            synth_diagnostics::PatchKind::SolveSmt { constraint, .. } => {
                if smt {
                    patch.apply(&current)
                } else {
                    warn!("synth fix: skipping SMT patch ({constraint}); pass --smt to solve");
                    Err(synth_diagnostics::PatchError::Unsupported(
                        "smt disabled".into(),
                    ))
                }
            }
            _ => patch.apply(&current),
        };

        match res {
            Ok(next) => {
                current = next;
                applied += 1;
            }
            Err(e) => {
                warn!("synth fix: skipping patch ({e})");
                skipped += 1;
            }
        }
    }

    info!(
        "synth fix: applied {applied} / {total} patch(es), skipped {skipped}",
        total = diag_patches.len() + refused_total,
    );

    if dry_run {
        print!("{current}");
    } else if current != source {
        std::fs::write(input, &current)
            .map_err(|e| anyhow::anyhow!("could not write {}: {e}", input.display()))?;
        info!("synth fix: wrote {}", input.display());
    }
    if refused_total > 0 {
        return Ok(EXIT_VALIDATION_ERRORS);
    }
    Ok(EXIT_SUCCESS)
}

/// Byte offset a patch is anchored to, for stable application order.
fn diag_patch_anchor_offset(
    d: &synth_diagnostics::Diagnostic,
    p: &synth_diagnostics::Patch,
) -> u32 {
    use synth_diagnostics::PatchKind;
    match &p.kind {
        PatchKind::ReplaceRange { range, .. } | PatchKind::DeleteRange { range } => {
            range.byte_start
        }
        PatchKind::InsertAt { at, .. } => *at,
        PatchKind::SolveSmt {
            target_range: Some(range),
            ..
        } => range.byte_start,
        PatchKind::AddStatement { .. }
        | PatchKind::RemoveStatement { .. }
        | PatchKind::SolveSmt { .. } => d
            .location
            .as_ref()
            .map_or(u32::MAX, |loc| loc.span.byte_start),
    }
}

/// Emit the JSON Schema for the diagnostic protocol to stdout.
fn schema(kind: SchemaKind) -> anyhow::Result<u8> {
    let schema = match kind {
        SchemaKind::Diagnostic => synth_diagnostics::diagnostic_schema(),
    };
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    serde_json::to_writer_pretty(&mut out, &schema)?;
    writeln!(&mut out)?;
    Ok(EXIT_SUCCESS)
}

fn write_diagnostics_to_stderr(
    diagnostics: &[synth_diagnostics::Diagnostic],
) -> anyhow::Result<()> {
    write_diagnostics(diagnostics, false)
}

/// `sim` diagnostics carry the actionable detail (the TOML error, the
/// measured value, the missing install) in `message`, so print it too.
fn write_sim_diagnostics(diagnostics: &[synth_diagnostics::Diagnostic]) -> anyhow::Result<()> {
    write_diagnostics(diagnostics, true)
}

fn write_diagnostics(
    diagnostics: &[synth_diagnostics::Diagnostic],
    include_message: bool,
) -> anyhow::Result<()> {
    let stderr = std::io::stderr();
    let mut err = stderr.lock();
    for d in diagnostics {
        let where_ = d.location.as_ref().map_or_else(
            || "?".into(),
            |l| format!("{}:{}-{}", l.file, l.span.byte_start, l.span.byte_end),
        );
        writeln!(
            &mut err,
            "{}: [{}] {} ({})",
            d.severity, d.code, d.title, where_
        )?;
        if include_message && let Some(message) = &d.message {
            writeln!(&mut err, "  {message}")?;
        }
    }
    Ok(())
}

fn supply_chain(input: &Path, registry_dir: Option<&Path>, format: Format) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse
        .ast
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("parse failed; cannot query supply chain"))?;
    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    let registry = load_registry(registry_dir)?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    let board = lowered
        .board
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("lowering produced no IR; cannot query supply chain"))?;

    let engine = synth_supply::SupplyEngine::new()
        .map_err(|e| anyhow::anyhow!("could not initialize supply engine: {e}"))?;

    let bom_entries: Vec<synth_supply::BomQueryEntry> = board
        .components
        .iter()
        .map(|inst| synth_supply::BomQueryEntry {
            ref_des: inst.refdes.clone(),
            part_id: inst
                .part
                .as_ref()
                .map_or_else(String::new, |p| p.id.to_string()),
            mpn: inst.part.as_ref().and_then(|p| p.mpn.clone()),
            lcsc_pn: inst.part.as_ref().and_then(|p| p.lcsc_pn.clone()),
        })
        .collect();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    let bom_map = rt
        .block_on(engine.query_bom(&bom_entries))
        .map_err(|e| anyhow::anyhow!("supply chain query failed: {e}"))?;

    match format {
        Format::Json => {
            println!("{}", serde_json::to_string_pretty(&bom_map)?);
        }
        Format::Human => {
            println!(
                "{:<6} {:<18} {:<10} {:<10} {:<8} {:<6} {:<10} {:<10}",
                "REF", "PART_ID", "PN", "STOCK", "QTY", "MOQ", "UNIT_PRICE", "LIFECYCLE"
            );
            println!("{}", "-".repeat(84));
            for (ref_des, statuses) in &bom_map {
                let inst = board.components.iter().find(|c| c.refdes == *ref_des);
                let part_id = inst
                    .and_then(|c| c.part.as_ref())
                    .map_or("?", |p| p.id.as_str());
                let default_pn = inst
                    .and_then(|c| c.part.as_ref())
                    .and_then(|p| p.lcsc_pn.as_deref().or(p.mpn.as_deref()))
                    .unwrap_or("-");

                if statuses.is_empty() {
                    println!(
                        "{:<6} {:<18} {:<10} {:<10} {:<8} {:<6} {:<10} {:<10}",
                        ref_des, part_id, default_pn, "UNKNOWN", "-", "-", "-", "Unknown"
                    );
                } else {
                    for s in statuses {
                        let stock_str = if s.in_stock { "YES" } else { "NO" };
                        let price_str = s
                            .unit_price_usd
                            .map_or("-".to_string(), |p| format!("${p:.4}"));
                        let lifecycle_str = format!("{:?}", s.lifecycle);
                        println!(
                            "{:<6} {:<18} {:<10} {:<10} {:<8} {:<6} {:<10} {:<10}",
                            ref_des,
                            part_id,
                            s.part_number,
                            stock_str,
                            s.stock_qty,
                            s.moq,
                            price_str,
                            lifecycle_str
                        );
                    }
                }
            }
        }
    }

    Ok(EXIT_SUCCESS)
}

fn parse_disposition(raw: &str) -> anyhow::Result<(String, synth_ir::AssemblyDisposition)> {
    let (refdes, kind) = raw.split_once('=').ok_or_else(|| {
        anyhow::anyhow!("disposition `{raw}` must be REF=KIND, e.g. J1=hand-assembly")
    })?;
    let refdes = refdes.trim();
    if refdes.is_empty() {
        anyhow::bail!("disposition `{raw}` names no reference designator");
    }
    let disposition = match kind.trim().to_ascii_lowercase().replace('_', "-").as_str() {
        "supplier-assembly" | "supplier" => synth_ir::AssemblyDisposition::SupplierAssembly,
        "hand-assembly" | "hand" => synth_ir::AssemblyDisposition::HandAssembly,
        "dnp" => synth_ir::AssemblyDisposition::Dnp,
        "mechanical" => synth_ir::AssemblyDisposition::Mechanical,
        other => anyhow::bail!(
            "unknown disposition `{other}`; use supplier-assembly, hand-assembly, dnp or mechanical"
        ),
    };
    Ok((refdes.to_string(), disposition))
}

fn procurement_lock(
    input: &Path,
    registry_dir: Option<&Path>,
    variant_name: Option<&str>,
    out: Option<&Path>,
    disposition_args: &[String],
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;
    if parse.has_errors() {
        anyhow::bail!("parse errors prevent procurement locking");
    }
    let ast = parse
        .ast
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("parse failed; cannot create procurement lock"))?;
    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    write_diagnostics_to_stderr(&resolved.diagnostics)?;
    if resolved
        .diagnostics
        .iter()
        .any(|d| d.severity.is_blocking())
    {
        anyhow::bail!("import errors prevent procurement locking");
    }
    let registry = load_registry(registry_dir)?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    write_diagnostics_to_stderr(&lowered.diagnostics)?;
    if lowered.has_errors() {
        anyhow::bail!("lowering errors prevent procurement locking");
    }
    let board = lowered.board.as_ref().ok_or_else(|| {
        anyhow::anyhow!("lowering produced no IR; cannot create procurement lock")
    })?;
    if board.components.is_empty() {
        anyhow::bail!("cannot lock a design without components");
    }
    let variant = match variant_name {
        Some(name) => Some(
            board
                .variants
                .iter()
                .find(|variant| variant.name == name)
                .ok_or_else(|| anyhow::anyhow!("unknown variant `{name}`"))?,
        ),
        None => None,
    };
    let mut dispositions = std::collections::BTreeMap::new();
    for raw in disposition_args {
        let (refdes, disposition) = parse_disposition(raw)?;
        if !board
            .components
            .iter()
            .any(|component| component.refdes == refdes)
        {
            anyhow::bail!("disposition names `{refdes}`, which this board does not have");
        }
        if let Some(previous) = dispositions.insert(refdes.clone(), disposition)
            && previous != disposition
        {
            anyhow::bail!("disposition for `{refdes}` is given twice with different values");
        }
    }
    let lock = synth_ir::lock_board_with_dispositions(board, variant, &dispositions)
        .map_err(|error| anyhow::anyhow!("procurement lock rejected: {error}"))?;
    let json = serde_json::to_string_pretty(&lock)? + "\n";
    if let Some(path) = out {
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, json)?;
        std::fs::rename(temporary, path)?;
    } else {
        print!("{json}");
    }
    Ok(EXIT_SUCCESS)
}

fn cost_report(input: &Path, out: Option<&Path>) -> anyhow::Result<u8> {
    let source = std::fs::read_to_string(input)
        .map_err(|error| anyhow::anyhow!("cannot read cost input {}: {error}", input.display()))?;
    let cost_input: synth_cost::CostInput = serde_json::from_str(&source)
        .map_err(|error| anyhow::anyhow!("invalid cost input {}: {error}", input.display()))?;
    let report = synth_cost::calculate(&cost_input)
        .map_err(|error| anyhow::anyhow!("cost calculation failed: {error}"))?;
    let json = serde_json::to_string_pretty(&report)? + "\n";
    if let Some(path) = out {
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, json)?;
        std::fs::rename(temporary, path)?;
    } else {
        print!("{json}");
    }
    Ok(EXIT_SUCCESS)
}

fn render(
    input: &Path,
    out_path: &Path,
    quality: RenderQuality,
    side: &str,
    width: u32,
    height: u32,
    registry_dir: Option<&Path>,
    svg: bool,
) -> anyhow::Result<u8> {
    let (source, file) = read_source(input)?;
    let parse = synth_parser::parse(&source, file.clone());
    write_diagnostics_to_stderr(&parse.diagnostics)?;

    let ast = parse
        .ast
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("parse failed; not rendering"))?;
    let import_root = input
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    let loader = synth_ir::FsImportLoader { root: import_root };
    let resolved = synth_ir::resolve_imports(ast, &loader, &file);
    write_diagnostics_to_stderr(&resolved.diagnostics)?;
    let registry = load_registry(registry_dir)?;
    let lowered = synth_ir::lower(&resolved.program, &registry, &file);
    write_diagnostics_to_stderr(&lowered.diagnostics)?;
    let board = lowered
        .board
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("lowering produced no IR; not rendering"))?;

    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let tmp_dir =
        std::env::temp_dir().join(format!("synth_render_{}_{}", std::process::id(), nonce));

    let export_res = synth_kicad::export(board, &tmp_dir)
        .map_err(|e| anyhow::anyhow!("kicad export for rendering failed: {e}"))?;

    let kicad_cli = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".into());

    let out_str = out_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid output path"))?;
    let pcb_str = export_res
        .pcb_path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("invalid pcb path"))?;

    let status = std::process::Command::new(&kicad_cli)
        .args([
            "pcb",
            "render",
            pcb_str,
            "--output",
            out_str,
            "--quality",
            quality.as_str(),
            "--side",
            side,
            "--width",
            &width.to_string(),
            "--height",
            &height.to_string(),
        ])
        .status()
        .map_err(|e| anyhow::anyhow!("failed to execute {kicad_cli}: {e}"))?;

    if !status.success() {
        std::fs::remove_dir_all(&tmp_dir).ok();
        anyhow::bail!("kicad-cli pcb render failed with status: {status}");
    }

    info!("rendered 3D PCB image -> {}", out_path.display());

    if svg {
        let svg_out = out_path.with_extension("svg");
        let svg_str = svg_out
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("invalid svg path"))?;
        let svg_status = std::process::Command::new(&kicad_cli)
            .args([
                "pcb",
                "export",
                "svg",
                pcb_str,
                "--output",
                svg_str,
                "--layers",
                "F.Cu,B.Cu,F.Silkscreen,Edge.Cuts",
            ])
            .status()
            .map_err(|e| anyhow::anyhow!("failed to execute {kicad_cli} for svg: {e}"))?;

        if svg_status.success() {
            info!("rendered 2D copper SVG -> {}", svg_out.display());
        } else {
            warn!("kicad-cli pcb export svg returned failure: {svg_status}");
        }
    }

    std::fs::remove_dir_all(&tmp_dir).ok();
    Ok(EXIT_SUCCESS)
}

#[cfg(test)]
mod tests {
    /// A model's placement routes with Tau, FastRoute, then FreeRouting; a named
    /// router or `--best-of` is still obeyed, and a design Synth places keeps
    /// the default engine.
    #[test]
    fn a_placement_with_no_router_named_routes_with_tau_then_the_others() {
        use super::{Engines, ExternalRouter};
        assert_eq!(
            Engines::for_route(None, false, true),
            Engines::FirstRouted(&synth_router::PLACEMENT_ENGINES)
        );
        assert_eq!(
            synth_router::PLACEMENT_ENGINES,
            [
                synth_router::RouterEngine::Tau,
                synth_router::RouterEngine::Fastroute,
                synth_router::RouterEngine::Freerouting
            ]
        );
        assert_eq!(
            Engines::for_route(Some(ExternalRouter::KicadRoutingTools), false, true),
            Engines::One
        );
        assert_eq!(Engines::for_route(None, true, true), Engines::BestOf);
        assert_eq!(Engines::for_route(None, false, false), Engines::One);
    }

    #[test]
    fn a_gated_dfm_stage_that_could_not_read_the_board_blocks_a_release() {
        assert!(super::dfm_blocks_release(true, true, None));
        assert!(!super::dfm_blocks_release(true, false, None));
        assert!(!super::dfm_blocks_release(false, true, None));
        let clean = synth_drc::dfm::DfmReport::default();
        assert!(!super::dfm_blocks_release(true, true, Some(&clean)));
    }

    #[test]
    fn an_unreadable_board_blocks_only_when_the_dfm_gate_is_on() {
        let profile = synth_drc::ManufacturerProfile::jlc_standard();
        let path =
            std::env::temp_dir().join(format!("synth_dfm_bad_{}.kicad_pcb", std::process::id()));
        std::fs::write(&path, "(kicad_pcb (via").expect("write board");
        let (ungated, _) = dfm_stage(&path, &profile, false);
        let (gated, _) = dfm_stage(&path, &profile, true);
        assert_eq!(ungated.status, NativeCheckStatus::Unknown);
        assert!(ungated.advisory, "an ungated unknown must not block");
        assert!(!gated.advisory, "a gated unknown must block");
        // The same path export_kicad takes: stage -> blocked -> manifest.
        let manifest = |gate: bool| {
            let (_, report) = dfm_stage(&path, &profile, gate);
            let blocked = dfm_blocks_release(true, gate, report.as_ref());
            let m = release::ReleaseManifest::new("t", Path::new("b.synth"), true, vec![], vec![])
                .with_release_blocked(blocked);
            serde_json::to_value(&m).expect("manifest json")["release_ready"].clone()
        };
        assert_eq!(manifest(true), serde_json::json!(false));
        assert_eq!(manifest(false), serde_json::json!(true));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_dfm_stage_lists_an_unreadable_arc_track_as_unsupported() {
        let profile = synth_drc::ManufacturerProfile::jlc_standard();
        let path =
            std::env::temp_dir().join(format!("synth_dfm_arc_{}.kicad_pcb", std::process::id()));
        std::fs::write(
            &path,
            r#"(kicad_pcb (arc (start 1 1) (end 2 2) (width 0.2) (layer "F.Cu") (net 1)))"#,
        )
        .expect("write board");
        let (evidence, _) = dfm_stage(&path, &profile, false);
        let _ = std::fs::remove_file(&path);
        assert!(
            evidence
                .unsupported
                .iter()
                .any(|u| u.contains("1 arc track(s)")),
            "{evidence:?}"
        );
    }

    #[test]
    fn the_capability_list_reports_each_profiles_own_minimums() {
        let descriptor = capability_descriptor();
        let profiles = descriptor["manufacturer_profiles"]
            .as_array()
            .expect("a profile list");
        assert_eq!(profiles.len(), 5);
        for entry in profiles {
            let name = entry["name"].as_str().expect("a name");
            let profile = synth_drc::ManufacturerProfile::from_name(name);
            let drill = synth_geometry::nm_to_mm(profile.min_drill_diameter_nm);
            assert!(
                (entry["min_drill_mm"].as_f64().unwrap() - drill).abs() < 1e-9,
                "{name}: the list says {} mm, the profile {drill} mm",
                entry["min_drill_mm"]
            );
        }
        let jlc = profiles
            .iter()
            .find(|p| p["name"] == "jlc-standard")
            .unwrap();
        assert_eq!(
            jlc["min_drill_mm"].as_f64(),
            Some(0.2),
            "JLCPCB's preferred hole"
        );
        for entry in profiles {
            let name = entry["name"].as_str().expect("a name");
            if synth_drc::ManufacturerProfile::OFFERING_VIA_IN_PAD.contains(&name) {
                assert_eq!(entry["offers"], serde_json::json!(["via_in_pad"]), "{name}");
            } else {
                assert!(entry.get("offers").is_none(), "{name}");
            }
        }
    }
    use super::*;

    /// The request every `route` caller builds carries the nets the DRC calls
    /// ground, found from the board's pins, so the router's return-via passes
    /// never fall back to guessing from names.
    #[test]
    fn a_tool_flag_overrides_the_environment_only_where_it_was_passed() {
        let mut tools = synth_router::ToolPaths {
            freerouting_jar: Some(PathBuf::from("/env/fr.jar")),
            krt_repo: Some(PathBuf::from("/env/krt")),
            ..synth_router::ToolPaths::default()
        };
        let options = RouterOptions {
            freerouting_jar: Some(PathBuf::from("/flag/fr.jar")),
            freerouting_java: None,
            fastroute_binary: None,
            oxitrace_binary: None,
            tau_binary: None,
            tau_span_vias: None,
            trouting_repo: None,
            trouting_python: None,
            pcb_router_binary: None,
            pcb_router_python: None,
            kicad_routing_tools_repo: None,
            kicad_routing_tools_python: Some(PathBuf::from("/flag/python")),
            escalation: KrtEscalation::Off,
            fab_tier: KrtFabTier::Standard,
            fab_overrides: None,
            same_net_pad_clearance: 0.1,
            via_cost: None,
            allow_via_in_pad: false,
            krt_fast: false,
            fine_pitch_return_via_advisory: false,
            timeout_secs: 60,
            synthesized_pads: SynthesizedPads::Preview,
        };
        apply_tool_flags(&mut tools, &options);
        assert_eq!(tools.freerouting_jar, Some(PathBuf::from("/flag/fr.jar")));
        assert_eq!(
            tools.krt_repo,
            Some(PathBuf::from("/env/krt")),
            "no flag keeps the environment"
        );
        assert_eq!(tools.krt_python, Some(PathBuf::from("/flag/python")));
        assert_eq!(tools.freerouting_java, None);
    }

    /// The flag has to survive the CLI's argument plumbing into the request;
    /// an option parsed but dropped would silently produce a shipping route.
    #[test]
    fn krt_fast_reaches_the_router_options() {
        let options = router_options(
            ExternalRouter::KicadRoutingTools,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            KrtEscalation::Board,
            KrtFabTier::Auto,
            None,
            0.1,
            None,
            false,
            true,
            false,
        );
        assert!(options.krt_fast);
        assert!(
            !router_options(
                ExternalRouter::KicadRoutingTools,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                KrtEscalation::Board,
                KrtFabTier::Auto,
                None,
                0.1,
                None,
                false,
                false,
                false,
            )
            .krt_fast
        );
    }

    #[test]
    fn the_route_request_carries_the_boards_ground_nets() {
        let source = r#"board "returns" { layers 2
            component U1: mcu "rp2350"
            component C1: capacitor "c_generic_0603" value "100nF"
            net "POWER_RETURN" { U1.gnd C1.p2 }
            net "SIGNAL" { U1.gp0 C1.p1 }
        }"#;
        let parse = synth_parser::parse(source, "returns.synth".to_string());
        let ast = parse.ast.as_ref().expect("parse");
        let registry = synth_registry::load_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../registry/parts"),
        )
        .expect("registry");
        let loader = synth_ir::FsImportLoader {
            root: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."),
        };
        let resolved = synth_ir::resolve_imports(ast, &loader, "returns.synth");
        let board = synth_ir::lower(&resolved.program, &registry, "returns.synth")
            .board
            .expect("board");
        let contract = serde_json::json!(synth_router::RoutingRules::for_board(&board));
        assert_eq!(contract["schema"], "synth.routing-rules.v1");
        assert_eq!(contract["return_metric"], "per_axis");
        assert_eq!(contract["nets"]["POWER_RETURN"]["role"], "ground");
        assert_eq!(contract["nets"]["SIGNAL"]["role"], "signal");
        let dir = std::env::temp_dir().join(format!("synth-ground-request-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let pcb = dir.join("returns.kicad_pcb");
        std::fs::write(&pcb, "(kicad_pcb)").expect("pcb");
        let result = synth_kicad::ExportResult {
            out_dir: dir.clone(),
            project_path: dir.join("returns.kicad_pro"),
            schematic_path: dir.join("returns.kicad_sch"),
            library_path: dir.join("returns.kicad_sym"),
            pcb_path: pcb,
            bom_path: dir.join("bom.csv"),
            warnings: Vec::new(),
        };
        let options = RouterOptions {
            freerouting_jar: None,
            freerouting_java: None,
            fastroute_binary: None,
            oxitrace_binary: None,
            tau_binary: None,
            tau_span_vias: None,
            trouting_repo: None,
            trouting_python: None,
            pcb_router_binary: None,
            pcb_router_python: None,
            kicad_routing_tools_repo: None,
            kicad_routing_tools_python: None,
            escalation: KrtEscalation::Off,
            fab_tier: KrtFabTier::Standard,
            fab_overrides: None,
            same_net_pad_clearance: 0.1,
            via_cost: None,
            allow_via_in_pad: false,
            krt_fast: false,
            fine_pitch_return_via_advisory: false,
            timeout_secs: 60,
            synthesized_pads: SynthesizedPads::Preview,
        };
        let request = build_route_request(
            &board,
            &result,
            synth_router::RouterEngine::KiCadRoutingTools,
            &options,
            &[],
        )
        .expect("request");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(serde_json::json!(request.routing_rules), contract);
        assert_eq!(request.ground_nets, vec!["POWER_RETURN".to_string()]);
        // SIGNAL is in no netclass and its GPIO pin could carry any edge rate,
        // so the request holds it to a return via rather than downgrading it.
        // Only a netclass declaring `edge_rate slow` is listed as an advisory.
        assert_eq!(
            request.return_via_critical_nets,
            Some(vec!["SIGNAL".to_string()])
        );
    }

    /// A stage that writes more than a pipe holds must still be read.
    ///
    /// The parent used to capture both pipes and poll `try_wait` without
    /// reading either. A child that fills the 64 KiB buffer blocks in
    /// `write`, so it never exits, `try_wait` never fires, and the stage
    /// burned its whole budget at 0% CPU before being killed — its output
    /// truncated and then rejected as unparseable JSON.
    ///
    /// 200 KiB on each stream is about what `synth validate --format json`
    /// emits for a dense board: 137626 bytes on the Class-C SDRAM card.
    #[cfg(unix)]
    #[test]
    fn a_chatty_child_does_not_deadlock_the_check_loop() {
        let args = [
            "-c".to_string(),
            "yes x | head -c 200000; yes e | head -c 200000 >&2".to_string(),
        ];
        let (output, timed_out) =
            run_check_child(Path::new("/bin/sh"), &args, 30).expect("run the child");

        assert!(!timed_out, "draining readers must prevent the deadlock");
        assert_eq!(output.stdout.len(), 200_000, "stdout must arrive whole");
        assert_eq!(output.stderr.len(), 200_000, "stderr must arrive whole");
        assert!(output.status.success());
    }

    /// More output than the cap is drained and discarded, not accumulated.
    #[cfg(unix)]
    #[test]
    fn a_child_that_floods_stdout_is_capped_and_marked() {
        let args = [
            "-c".to_string(),
            format!("yes x | head -c {}", CHECK_STDOUT_CAP + 4 * 1024 * 1024),
        ];
        let (output, timed_out) =
            run_check_child(Path::new("/bin/sh"), &args, 30).expect("run the child");
        assert!(!timed_out);
        assert_eq!(output.stdout.len(), CHECK_STDOUT_CAP);
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("was truncated"),
            "the truncation must be visible"
        );
    }

    /// The budget still has to end a child that genuinely hangs, and a
    /// killed child is reported as timed out rather than as a clean run.
    #[cfg(unix)]
    #[test]
    fn a_hung_child_is_killed_at_the_budget() {
        let args = ["-c".to_string(), "sleep 30".to_string()];
        let started = std::time::Instant::now();
        let (output, timed_out) =
            run_check_child(Path::new("/bin/sh"), &args, 1).expect("run the child");

        assert!(timed_out, "a child past its budget is a timeout");
        assert!(!output.status.success());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the budget must cut the child off, not wait for it"
        );
    }

    #[test]
    fn maps_kicad_electrical_types() {
        assert_eq!(map_kicad_electrical_type("power_in"), "power_input");
        assert_eq!(map_kicad_electrical_type("power_out"), "power_output");
        assert_eq!(map_kicad_electrical_type("input"), "input");
        assert_eq!(map_kicad_electrical_type("output"), "output");
        assert_eq!(map_kicad_electrical_type("bidirectional"), "bidirectional");
        assert_eq!(map_kicad_electrical_type("passive"), "passive");
        assert_eq!(map_kicad_electrical_type("tri_state"), "three_statable");
        assert_eq!(
            map_kicad_electrical_type("open_collector"),
            "open_drain_low"
        );
        assert_eq!(map_kicad_electrical_type("open_emitter"), "open_drain_high");
        assert_eq!(map_kicad_electrical_type("analog"), "analog");
        assert_eq!(map_kicad_electrical_type("clock"), "clock");
        assert_eq!(map_kicad_electrical_type("nc"), "do_not_connect");
        assert_eq!(map_kicad_electrical_type("no_connect"), "do_not_connect");
        // Unknown types degrade to unclassified rather than failing.
        assert_eq!(map_kicad_electrical_type("weird_type"), "unclassified");
    }

    #[test]
    fn infers_kind_from_lib_and_symbol() {
        assert_eq!(infer_kind("Device:R"), "resistor");
        assert_eq!(infer_kind("Device:C"), "capacitor");
        assert_eq!(infer_kind("Device:L"), "inductor");
        assert_eq!(infer_kind("Connector:J1"), "connector");
        assert_eq!(infer_kind("Regulator_Linear:AMS1117-3.3"), "ic");
        assert_eq!(infer_kind("MCU_Microchip_ATmega:ATmega328P"), "ic");
    }

    fn language_constraints() -> std::collections::BTreeSet<String> {
        fn variants<T: serde::de::DeserializeOwned>(statement: &str) -> Vec<String> {
            // serde lists the valid variants in its unknown-variant error; reading them keeps
            // this list from drifting away from the AST.
            let err = serde_json::from_value::<T>(serde_json::json!({"kind": "?"}))
                .err()
                .expect("an unknown attribute kind must be rejected")
                .to_string();
            let listed = err
                .split_once("expected")
                .expect("serde lists the variants")
                .1;
            listed
                .split('`')
                .skip(1)
                .step_by(2)
                .map(|attr| format!("{statement}.{attr}"))
                .collect()
        }
        [
            variants::<synth_ast::NetclassAttr>("netclass"),
            variants::<synth_ast::DiffPairAttr>("diff_pair"),
            variants::<synth_ast::KeepoutAttr>("keepout"),
        ]
        .concat()
        .into_iter()
        .collect()
    }

    fn limit_entries(descriptor: &serde_json::Value, section: &str) -> Vec<serde_json::Value> {
        descriptor[section]
            .as_array()
            .unwrap_or_else(|| panic!("descriptor must carry a `{section}` array"))
            .clone()
    }

    #[test]
    fn every_language_constraint_is_supported_unsupported_or_unverified() {
        let descriptor = capability_descriptor();
        let mut classified = std::collections::BTreeSet::new();
        for (statement, attrs) in descriptor["geometry_and_constraints"]["routing_constraints"]
            .as_object()
            .unwrap()
        {
            for attr in attrs.as_array().unwrap() {
                classified.insert(format!("{statement}.{}", attr.as_str().unwrap()));
            }
        }
        for section in ["unsupported", "unverified"] {
            for entry in limit_entries(&descriptor, section) {
                if let Some(constraint) = entry["constraint"].as_str() {
                    classified.insert(constraint.to_string());
                }
            }
        }

        let unclassified: Vec<_> = language_constraints()
            .into_iter()
            .filter(|c| !classified.contains(c))
            .collect();
        assert!(
            unclassified.is_empty(),
            "unclassified constraints: {unclassified:?}"
        );
    }

    #[test]
    fn limit_entries_are_named_and_refer_to_real_constraints() {
        let descriptor = capability_descriptor();
        let language = language_constraints();
        let mut ids = std::collections::BTreeSet::new();
        for section in ["unsupported", "unverified"] {
            let entries = limit_entries(&descriptor, section);
            assert!(!entries.is_empty(), "`{section}` must not be empty");
            for entry in entries {
                let id = entry["id"].as_str().unwrap();
                assert!(
                    !entry["summary"].as_str().unwrap().is_empty(),
                    "{id} has no summary"
                );
                assert!(ids.insert(id.to_string()), "duplicate limit id {id}");
                if let Some(constraint) = entry["constraint"].as_str() {
                    assert!(
                        language.contains(constraint),
                        "{id} names unknown {constraint}"
                    );
                }
            }
        }
    }

    #[test]
    fn routed_segments_map_back_to_ir_nets_and_layers() {
        let registry = synth_registry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("registry")
                .join("parts"),
        )
        .expect("registry must load");
        let src = r#"board "t" {
  layers 4
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  connect R1.p1 -> R2.p1 as "PWR"
}
"#;
        let parse = synth_parser::parse(src, "t.synth".to_string());
        let ast = parse.ast.as_ref().expect("parse");
        let board = synth_ir::lower(ast, &registry, "t.synth")
            .board
            .expect("board");
        let net = board
            .nets
            .iter()
            .find(|net| net.name == "PWR")
            .expect("net")
            .id;
        let text = r#"(kicad_pcb
          (layers (0 "F.Cu" signal) (1 "In1.Cu" power) (2 "In2.Cu" power) (3 "B.Cu" signal))
          (net 0 "")
          (net 1 "PWR")
          (segment (start 0 0) (end 5 0) (width 0.25) (layer "B.Cu") (net 1))
        )"#;
        let pcb = synth_router::pcb_read::PcbBoard::parse(text).expect("pcb parse");
        let routing = routing_from_routed(&board, &pcb);
        assert_eq!(routing.segments.len(), 1, "one segment maps");
        assert_eq!(routing.segments[0].net, net, "net matched by name");
        assert_eq!(routing.segments[0].layer, synth_geometry::Layer::Bottom);
    }

    /// A minimal board for the routed-SI/PI read-back tests.
    fn routed_check_board() -> synth_ir::Board {
        let parse = synth_parser::parse(r#"board "t" { layers 2 }"#, "t.synth".to_string());
        let ast = parse.ast.as_ref().expect("parse");
        synth_ir::lower(ast, &synth_registry::Registry::default(), "t.synth")
            .board
            .expect("board")
    }

    #[test]
    fn a_missing_routed_board_is_a_blocking_finding() {
        let board = routed_check_board();
        let profile = synth_drc::ManufacturerProfile::from_name("jlc-standard");
        let findings = synth_drc_on_routed(
            &board,
            std::path::Path::new("/nonexistent/synth-routed-board.kicad_pcb"),
            &profile,
        );
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].code, "E-SYNTH-DRC-022");
        assert!(
            findings[0].is_blocking(),
            "an unreadable routed board must block, not read as clean"
        );
    }

    #[test]
    fn a_malformed_routed_board_is_a_blocking_finding() {
        let board = routed_check_board();
        let profile = synth_drc::ManufacturerProfile::from_name("jlc-standard");
        let path =
            std::env::temp_dir().join(format!("synth-malformed-{}.kicad_pcb", std::process::id()));
        std::fs::write(&path, "(kicad_pcb (unbalanced").expect("write scratch board");
        let findings = synth_drc_on_routed(&board, &path, &profile);
        let _ = std::fs::remove_file(&path);
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].code, "E-SYNTH-DRC-022");
        assert!(findings[0].is_blocking());
    }

    #[test]
    fn a_truncated_or_unparseable_validate_stdout_is_not_a_pass() {
        assert!(validate_stdout_passed(br#"{"diagnostics": []}"#));
        assert!(!validate_stdout_passed(br#"{"diagnostics": [{"code":"E-"#));
        assert!(!validate_stdout_passed(b""));
        assert!(!validate_stdout_passed(
            br#"{"diagnostics": [], "parse_error": true}"#
        ));
    }

    #[test]
    fn a_timed_out_source_stage_is_unknown_not_failed() {
        assert_eq!(source_stage_status(true, false), "unknown");
        assert_eq!(source_stage_status(false, true), "pass");
        assert_eq!(source_stage_status(false, false), "fail");
    }

    #[test]
    fn replacing_evidence_removes_the_stale_verdict() {
        let dir =
            std::env::temp_dir().join(format!("synth-evidence-replace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join(synth_mcp::evidence::EVIDENCE_FILE);
        std::fs::write(&path, b"stale").expect("seed");
        replace_evidence(&path, b"fresh").expect("replace");
        assert_eq!(std::fs::read(&path).expect("read"), b"fresh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn simulation_scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "synth_simulation_stage_{label}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        std::fs::write(dir.join("d.synth"), "").expect("write design");
        std::fs::write(dir.join("d.sim.toml"), "").expect("write sidecar");
        dir
    }

    #[cfg(unix)]
    fn fake_sim_report(dir: &Path, report: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("fake-synth");
        std::fs::write(&path, format!("#!/bin/sh\ncat <<'JSON'\n{report}\nJSON\n"))
            .expect("write fake synth");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .expect("make fake synth executable");
        wait_until_executable(&path);
        path
    }

    /// Block until `path` can actually be executed.
    ///
    /// Writing a script and immediately running it races with every other
    /// thread in this test binary: a concurrent `fork` copies this thread's
    /// still-open write descriptor into a child that has not `exec`ed yet, and
    /// until that child does, the kernel refuses to execute the script with
    /// `ETXTBSY`. The script itself is already complete and correct, so the
    /// only fix needed is to wait the window out here rather than let a sibling
    /// test's timing decide whether this one passes.
    ///
    /// Once one execution succeeds the wait is permanent: this thread's own
    /// descriptor is closed, nothing reopens the file for writing, so no new
    /// `ETXTBSY` window can open.
    #[cfg(unix)]
    fn wait_until_executable(path: &Path) {
        for _ in 0..100 {
            match std::process::Command::new(path).output() {
                Ok(_) => return,
                Err(error) if error.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                Err(error) => panic!("{} is not executable: {error}", path.display()),
            }
        }
        panic!("{} stayed busy", path.display());
    }

    #[cfg(unix)]
    #[test]
    fn a_simulation_report_with_one_checked_limit_passes() {
        let dir = simulation_scratch("one-limit");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": true, "limits_checked": 1, "diagnostics": []}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "pass", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_simulation_report_without_limits_checked_is_unknown() {
        let dir = simulation_scratch("absent-limits");
        let exe = fake_sim_report(&dir, r#"{"passed": true, "diagnostics": []}"#);
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "unknown", "{stage:#}");
        assert_eq!(stage["reason"], "no limits checked", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_simulation_report_with_only_an_ngspice_error_is_unknown() {
        let dir = simulation_scratch("ngspice-error");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": false, "limits_checked": 1, "diagnostics": [
                {"code": "E-SYNTH-SIM-006", "severity": "error"}
            ]}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "unknown", "{stage:#}");
        assert_eq!(stage["reason"], "simulator did not finish", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_simulation_limit_violation_stays_fail() {
        let dir = simulation_scratch("limit");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": false, "limits_checked": 1, "diagnostics": [
                {"code": "E-SYNTH-SIM-004", "severity": "error"}
            ]}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "fail", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_limit_violation_wins_over_an_ngspice_error() {
        let dir = simulation_scratch("limit-and-error");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": false, "limits_checked": 1, "diagnostics": [
                {"code": "E-SYNTH-SIM-006", "severity": "error"},
                {"code": "E-SYNTH-SIM-004", "severity": "error"}
            ]}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "fail", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_measurement_wins_over_an_ngspice_error() {
        let dir = simulation_scratch("measure-and-error");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": false, "limits_checked": 1, "diagnostics": [
                {"code": "E-SYNTH-SIM-006", "severity": "error"},
                {"code": "E-SYNTH-SIM-003", "severity": "error"}
            ]}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "fail", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn an_ngspice_error_with_passed_true_is_still_unknown() {
        let dir = simulation_scratch("error-passed");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": true, "limits_checked": 1, "diagnostics": [
                {"code": "E-SYNTH-SIM-006", "severity": "error"}
            ]}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "unknown", "{stage:#}");
        assert_eq!(stage["reason"], "simulator did not finish", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_report_with_absent_diagnostics_is_not_a_pass() {
        let dir = simulation_scratch("absent-diagnostics");
        let exe = fake_sim_report(&dir, r#"{"passed": false, "limits_checked": 1}"#);
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "fail", "{stage:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_report_with_an_empty_diagnostic_list_is_not_a_pass() {
        let dir = simulation_scratch("empty-diagnostics");
        let exe = fake_sim_report(
            &dir,
            r#"{"passed": false, "limits_checked": 1, "diagnostics": []}"#,
        );
        let stage = simulation_stage(&exe, &dir.join("d.synth"), None, 10, &[], true);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "fail", "{stage:#}");
    }

    #[test]
    fn a_simulation_that_cannot_spawn_is_unknown() {
        let dir = simulation_scratch("spawn");
        let stage = simulation_stage(
            &dir.join("missing-synth"),
            &dir.join("d.synth"),
            None,
            10,
            &[],
            true,
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(stage["status"], "unknown", "{stage:#}");
        assert_eq!(stage["reason"], "simulation setup failed", "{stage:#}");
        assert!(
            stage["detail"]
                .as_str()
                .is_some_and(|detail| detail.contains("could not run `synth sim`")),
            "{stage:#}"
        );
    }
}

#[cfg(test)]
mod gate_tests {
    use super::{
        GateAction, discard_routed_artifacts, replace_gate_action, route_counts_are_clean,
    };
    use synth_router::result::{DrcCounts, RouteArtifacts};

    fn drc(errors: usize, unconnected: usize) -> DrcCounts {
        DrcCounts {
            errors,
            unconnected,
            warnings: 15,
        }
    }

    #[test]
    fn a_route_is_clean_only_with_no_open_nets_and_no_kicad_blockers() {
        assert!(route_counts_are_clean(0, Some(&drc(0, 0))));
        assert!(!route_counts_are_clean(0, Some(&drc(1, 0))));
        assert!(!route_counts_are_clean(0, Some(&drc(0, 2))));
        assert!(!route_counts_are_clean(1, Some(&drc(0, 0))));
        assert!(!route_counts_are_clean(0, None));
    }

    #[test]
    fn the_gate_never_ships_a_tuned_placement_it_could_not_judge() {
        assert_eq!(replace_gate_action(false, true), GateAction::Keep);
        assert_eq!(replace_gate_action(false, false), GateAction::RetryDefault);
        // No router: nothing can judge the tuned board, and the default would
        // not route either, so export the default without a second attempt.
        assert_eq!(
            replace_gate_action(true, false),
            GateAction::DefaultUnrouted
        );
        assert_eq!(replace_gate_action(true, true), GateAction::DefaultUnrouted);
    }

    #[test]
    fn discarding_a_rejected_route_removes_its_files_and_keeps_the_baseline() {
        let dir = std::env::temp_dir().join(format!("synth-discard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let engine = dir.join("freerouting");
        std::fs::create_dir_all(&engine).unwrap();
        let touch = |p: &std::path::Path| {
            std::fs::write(p, "x").unwrap();
            p.to_path_buf()
        };
        let baseline = touch(&dir.join("b.kicad_pcb"));
        let candidate = touch(&engine.join("b.routed.kicad_pcb"));
        let drc = touch(&engine.join("b.drc.json"));
        let artifacts = RouteArtifacts {
            baseline: baseline.clone(),
            candidate: Some(candidate.clone()),
            partial_candidate: None,
            delivered: Some(candidate.clone()),
            session_log: None,
            ses: None,
            router_report: None,
            connectivity_report: None,
            quality_report: None,
            drc_report: Some(drc.clone()),
        };

        discard_routed_artifacts(&artifacts);
        discard_routed_artifacts(&artifacts); // already gone is fine

        assert!(baseline.exists());
        assert!(!candidate.exists());
        assert!(!drc.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
