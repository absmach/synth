// SPDX-License-Identifier: Apache-2.0

//! What an external router is asked to do, and under which limits.
//!
//! The request is deliberately explicit about every limit rather than
//! inheriting ambient defaults from the environment. An external router is
//! an unbounded, non-deterministic third party: without a stated wall-clock
//! budget and output cap, one hung JVM becomes a hung release pipeline.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::failure::{RouterFailure, RouterFailureReason, RouterStage};

/// Which engine generates the copper.
///
/// Tau is the default when its CLI and KiCad 10 CLI are available; FastRoute
/// is the fallback managed Java-free binary. FreeRouting is the managed JAR
/// path, and KiCadRoutingTools an external checkout with its own Python
/// environment. There is no
/// built-in fallback: if the selected engine cannot run, the run fails
/// (see [`crate::RouterFailure`]).
/// [`Self::Internal`] is the workspace's own deterministic router: it is
/// never the default and never enters a best-of portfolio, so "which router
/// produced this copper" is always an explicit name or a deliberate internal
/// run the record states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RouterEngine {
    /// FreeRouting, driven through the managed JAR + Java runtime.
    Freerouting,
    /// KiCadRoutingTools, driven from an external checkout.
    #[serde(rename = "kicad-routing-tools", alias = "kicadroutingtools")]
    KiCadRoutingTools,
    /// FastRoute, a Java-free Rust port of FreeRouting speaking the same
    /// Specctra DSN→SES contract. One managed binary, with no checkout or
    /// Python environment to provision: it routes where Tau is not installed.
    #[serde(rename = "fastroute", alias = "fast-route")]
    Fastroute,
    /// Oxitrace, a Rust port of FreeRouting speaking the same Specctra
    /// DSN→SES contract (it accepts FreeRouting's own `-de`/`-do`/`-mp`/`-mt`
    /// flags). Driven as an optional external binary, like FastRoute.
    Oxitrace,
    /// Trouting, a Python autorouter that reads and writes the `.kicad_pcb`
    /// directly through KiCad's `pcbnew` bindings — no Specctra round trip.
    /// Driven from an external checkout, like KiCadRoutingTools.
    Trouting,
    /// pcb-router, an Apache-2.0 Python autorouter (BGA escapes, bus
    /// routing, DRC-checked finish rounds) driven through its `route.json`
    /// config and CLI. Driven as an installed binary from a venv, like
    /// KiCadRoutingTools' checkout but with no Specctra round trip.
    #[serde(rename = "pcb-router", alias = "pcb_router")]
    PcbRouter,
    /// Tau routes a KiCad project using the compiler’s net and process rules.
    /// The default engine. It is built from its own checkout, so a machine
    /// may lack it: see [`default_engine`].
    #[default]
    Tau,
    /// The workspace's own deterministic router (`synth-route`).
    ///
    /// Not driven through the request-only contract — it needs the compiled
    /// board, which only the compiling surface has — so a caller that asks
    /// `route()` for it gets a structured refusal rather than copper from a
    /// surprise engine.
    Internal,
    /// Copper imported from the board's own `.kicad_pcb` and merged back by
    /// the copper sidecar. No engine ran; the imported copper is validated by
    /// the same independent checks a routed candidate faces.
    Imported,
}

impl RouterEngine {
    /// Stable kebab-case identifier used in report fields and CLI values.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Freerouting => "freerouting",
            Self::KiCadRoutingTools => "kicad-routing-tools",
            Self::Fastroute => "fastroute",
            Self::Oxitrace => "oxitrace",
            Self::Trouting => "trouting",
            Self::PcbRouter => "pcb-router",
            Self::Tau => "tau",
            Self::Internal => "internal",
            Self::Imported => "imported",
        }
    }

    /// Parse the identifier produced by [`RouterEngine::as_str`].
    ///
    /// Returns `None` for anything else rather than defaulting, so a typo
    /// in configuration is an error the caller must handle instead of
    /// quietly routing with a different engine than the one requested.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "freerouting" | "free-routing" => Some(Self::Freerouting),
            "kicad-routing-tools" | "kicadroutingtools" | "krt" => Some(Self::KiCadRoutingTools),
            "fastroute" | "fast-route" | "fast_route" => Some(Self::Fastroute),
            "oxitrace" | "oxi-trace" | "oxt" => Some(Self::Oxitrace),
            "trouting" => Some(Self::Trouting),
            "pcb-router" | "pcb_router" | "pcbrouter" => Some(Self::PcbRouter),
            "tau" => Some(Self::Tau),
            "internal" | "synth-route" => Some(Self::Internal),
            "imported" => Some(Self::Imported),
            _ => None,
        }
    }

    /// File-name fragment identifying artifacts this engine produced.
    ///
    /// Keeping the router name in the artifact name is what makes "which
    /// engine made this copper" answerable from the filesystem alone,
    /// without reading a report.
    #[must_use]
    pub fn artifact_tag(self) -> &'static str {
        match self {
            Self::Freerouting => "freerouting",
            Self::KiCadRoutingTools => "kicadroutingtools",
            Self::Fastroute => "fastroute",
            Self::Oxitrace => "oxitrace",
            Self::Trouting => "trouting",
            Self::PcbRouter => "pcbrouter",
            Self::Tau => "tau",
            Self::Internal => "internal",
            Self::Imported => "imported",
        }
    }

    /// The engine a design with no explicit `--router` choice should route
    /// with, and why: Tau, or FastRoute on a machine without Tau, unless a
    /// component asks for an escape method or layers. Neither has a separate
    /// escape stage, so `escape { off }` asks nothing of them. A requested
    /// method or layer they cannot follow (see
    /// [`Self::escape_request_ignored`]), so such a design selects
    /// KiCadRoutingTools. An explicit operator/agent choice always
    /// outranks this recommendation; callers that accept one must check it
    /// first.
    #[must_use]
    pub fn recommended_for_board(board: &synth_ir::Board) -> (Self, &'static str) {
        Self::recommended_given(board, tau_is_installed())
    }

    /// [`Self::recommended_for_board`] using this run's effective tool paths.
    /// Per-call CLI/MCP binary overrides must participate in default selection
    /// just as environment and `PATH` installations do.
    #[must_use]
    pub fn recommended_for_board_with_tools(
        board: &synth_ir::Board,
        tools: &crate::ToolPaths,
    ) -> (Self, &'static str) {
        Self::recommended_given(board, crate::tau::capability(tools).available)
    }

    /// [`Self::recommended_for_board`] for a machine that has Tau or not.
    #[must_use]
    pub fn recommended_given(board: &synth_ir::Board, tau_installed: bool) -> (Self, &'static str) {
        if Self::default().escape_request_ignored(board) {
            return (
                Self::KiCadRoutingTools,
                "a component asks for an escape method or layers, which only \
                 kicad-routing-tools follows",
            );
        }
        if tau_installed {
            (Self::Tau, "default engine")
        } else {
            (
                Self::Fastroute,
                "Tau, the default engine, is not installed (set SYNTH_TAU_BIN or put `tau` on \
                 PATH); FastRoute routes instead",
            )
        }
    }

    /// Whether the design asks for an escape (a method or layers, not
    /// `escape { off }`) that this engine routes without following.
    #[must_use]
    pub fn escape_request_ignored(self, board: &synth_ir::Board) -> bool {
        self != Self::KiCadRoutingTools
            && board
                .components
                .iter()
                .any(|c| c.escape.as_ref().is_some_and(|intent| !intent.off))
    }

    /// Engines eligible for automatic selection.
    #[must_use]
    pub fn portfolio() -> Vec<Self> {
        Self::all().into_iter().collect()
    }

    /// All external engines, in the order capability discovery reports them.
    ///
    /// The default engine leads, so a caller reading the first entry gets the
    /// engine an unconfigured run would use.
    #[must_use]
    pub fn all() -> [Self; 7] {
        [
            Self::Tau,
            Self::Fastroute,
            Self::KiCadRoutingTools,
            Self::Freerouting,
            Self::Oxitrace,
            Self::Trouting,
            Self::PcbRouter,
        ]
    }
}

/// Whether Tau can route on this machine: its CLI and KiCad's are found
/// through the environment. Probed once for the process.
#[must_use]
pub fn tau_is_installed() -> bool {
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| crate::tau::capability(&crate::ToolPaths::from_env()).available)
}

/// The engine a run with no router named uses: Tau, or FastRoute where Tau
/// is not installed.
#[must_use]
pub fn default_engine() -> RouterEngine {
    if tau_is_installed() {
        RouterEngine::Tau
    } else {
        RouterEngine::Fastroute
    }
}

/// The default engine available through this run's effective tool paths.
#[must_use]
pub fn default_engine_with_tools(tools: &crate::ToolPaths) -> RouterEngine {
    if crate::tau::capability(tools).available {
        RouterEngine::Tau
    } else {
        RouterEngine::Fastroute
    }
}

impl std::fmt::Display for RouterEngine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Hard bounds applied to every external run.
///
/// The defaults are chosen so an unattended release pipeline terminates
/// rather than hanging: 20 minutes of router work, then a deterministic
/// failure with the baseline intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RouterLimits {
    /// Wall-clock budget for the whole engine invocation, including
    /// SES import and zone refill.
    pub wall_clock: Duration,
    /// Maximum bytes captured from each of stdout and stderr.
    ///
    /// Output beyond the cap is dropped, not truncated into the report:
    /// a run that printed megabytes of progress is a signal, and keeping
    /// the first `n` bytes would misrepresent it.
    pub max_output_bytes: usize,
    /// Maximum optimization passes handed to the engine.
    pub max_passes: u32,
    /// Maximum engine worker threads.
    pub max_threads: u32,
    /// Maximum bytes read when parsing a router report.
    pub max_report_bytes: u64,
}

impl Default for RouterLimits {
    fn default() -> Self {
        Self {
            wall_clock: Duration::from_mins(20),
            max_output_bytes: 1024 * 1024,
            max_passes: 40,
            max_threads: 4,
            max_report_bytes: 64 * 1024 * 1024,
        }
    }
}

impl RouterLimits {
    /// Apply a wall-clock override, ignoring non-positive values.
    ///
    /// A zero or negative budget would kill every run instantly, so it is
    /// treated as "no override given" rather than as a request to fail.
    #[must_use]
    pub fn with_wall_clock(mut self, secs: u64) -> Self {
        if secs > 0 {
            self.wall_clock = Duration::from_secs(secs);
        }
        self
    }

    /// Apply a pass-count override, ignoring zero.
    #[must_use]
    pub fn with_passes(mut self, passes: u32) -> Self {
        if passes > 0 {
            self.max_passes = passes;
        }
        self
    }

    /// Apply a thread-count override, ignoring zero.
    #[must_use]
    pub fn with_threads(mut self, threads: u32) -> Self {
        if threads > 0 {
            self.max_threads = threads;
        }
        self
    }
}

/// FreeRouting-specific knobs.
///
/// These are the only options that reach the FreeRouting adapter. Keeping
/// them in a per-engine struct is what stops a KiCadRoutingTools flag from
/// leaking into the FreeRouting contract, where it would be silently
/// ignored — or worse, forwarded to the JAR and change its behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeroutingOptions {
    /// Route from a freshly written netlist rather than from whatever
    /// copper the input board already carried.
    ///
    /// This is the difference between a real route and a plausible-looking
    /// no-op: without it, stale Synth copper survives the round trip and
    /// is indistinguishable from copper the engine produced.
    pub clean_netlist: bool,
    /// Retain the `.ses` file and engine log next to the routed board.
    pub retain_session: bool,
}

impl Default for FreeroutingOptions {
    fn default() -> Self {
        Self {
            clean_netlist: true,
            retain_session: true,
        }
    }
}

/// FastRoute-specific knobs.
///
/// FastRoute shares FreeRouting's DSN→SES round trip and its pass/thread
/// limits, so only the flags that change which algorithm runs live here.
/// Keeping them separate stops a FreeRouting or KRT flag from reaching an
/// engine that would silently ignore it while the run record claimed it
/// had been applied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastrouteOptions {
    /// Byte-identical Freerouting behaviour (deterministic, slower).
    pub parity: bool,
    /// FastRoute's bug fixes and routing improvements (on by default).
    pub enhancements: bool,
    /// Extra shuffled-order starts when connections remain unrouted.
    pub multi_start: Option<u32>,
}

impl Default for FastrouteOptions {
    fn default() -> Self {
        Self {
            parity: std::env::var_os("SYNTH_FASTROUTE_PARITY").is_some(),
            enhancements: std::env::var("SYNTH_FASTROUTE_ENHANCEMENTS")
                .ok()
                .is_none_or(|value| !matches!(value.as_str(), "0" | "false" | "no")),
            multi_start: std::env::var("SYNTH_FASTROUTE_MULTI_START")
                .ok()
                .and_then(|value| value.parse().ok()),
        }
    }
}

/// Oxitrace-specific knobs.
///
/// Oxitrace shares FreeRouting's DSN→SES round trip and pass/thread limits,
/// so only the flag that changes its search behaviour lives here. It is a
/// GPL-3.0 program driven as a separate process over files, exactly like
/// FreeRouting and FastRoute; nothing of it is linked or vendored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OxitraceOptions {
    /// Replace time limits with work limits, so the same board always
    /// routes the same way (the engine's `--deterministic`).
    pub deterministic: bool,
}

impl Default for OxitraceOptions {
    fn default() -> Self {
        Self {
            deterministic: std::env::var("SYNTH_OXITRACE_DETERMINISTIC")
                .is_ok_and(|value| !matches!(value.as_str(), "" | "0" | "false" | "no")),
        }
    }
}

/// Trouting-specific knobs.
///
/// Trouting routes the `.kicad_pcb` directly and reads the board's own net
/// classes and custom rules, so the shared limits travel as its
/// `--max-minutes`/`--jobs` flags and only its portfolio controls live here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TroutingOptions {
    /// What a track on a plane layer costs against 1 on a signal layer, in
    /// every setup (`--plane-cost`). Absent, each of the engine's setups
    /// keeps its own cost. A high value such as 1000 keeps planes whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_cost: Option<f64>,
    /// How many of the engine's routing setups to try, best result kept
    /// (`--tries`). Absent, the engine tries its full portfolio.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tries: Option<u32>,
    /// Ask Trouting for part-move suggestions when a board does not route.
    /// Off by default: a suggestion search re-routes the board repeatedly,
    /// and Synth — which owns placement — has no use for advice it cannot
    /// apply to the candidate it is validating.
    pub suggest: bool,
}

impl Default for TroutingOptions {
    fn default() -> Self {
        Self {
            plane_cost: std::env::var("SYNTH_TROUTING_PLANE_COST")
                .ok()
                .and_then(|value| value.trim().parse::<f64>().ok())
                .filter(|cost| *cost >= 1.0),
            tries: std::env::var("SYNTH_TROUTING_TRIES")
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
                .filter(|tries| *tries > 0),
            suggest: false,
        }
    }
}

/// pcb-router-specific knobs.
///
/// pcb-router is driven through a `route.json` the adapter drafts from the
/// engine's own `plan` and then pins down: no flexible pin groups (so no
/// pin swaps), no movable parts, substrate untouched. Only the finish
/// phase's round count — its main effort/latency dial — is operator-facing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcbRouterOptions {
    /// Finish rounds: each routes what KiCad still reports unconnected and
    /// adds plane vias, kept only when the real unconnected count drops
    /// (`finish.rounds`, upstream default 3).
    pub finish_rounds: u32,
}

impl Default for PcbRouterOptions {
    fn default() -> Self {
        Self {
            finish_rounds: std::env::var("SYNTH_PCB_ROUTER_FINISH_ROUNDS")
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok())
                .filter(|rounds| *rounds > 0)
                .unwrap_or(3),
        }
    }
}

/// How far KiCadRoutingTools may relax rules to reach the fab floor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KrtEscalation {
    /// Never relax; fail instead.
    Off,
    /// Preserve the board's own declared minimums.
    #[default]
    Board,
    /// May fall back to the fabrication capability floor.
    Fab,
}

impl KrtEscalation {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Board => "board",
            Self::Fab => "fab",
        }
    }
}

/// KiCadRoutingTools-specific knobs.
///
/// Recorded as provenance rather than inferred: which floor and which
/// escalation a board was routed against changes what the resulting copper
/// is allowed to claim, so it has to be reproducible from the run record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KiCadRoutingToolsOptions {
    pub escalation: KrtEscalation,
    /// Fabrication capability tier: `standard`, `advanced`, or `auto`.
    pub fab_tier: String,
    /// Optional operator-supplied fab-floor override file, applied when
    /// `escalation` permits falling back to the fabrication floor.
    #[serde(default)]
    pub fab_overrides: Option<PathBuf>,
    /// Minimum same-net pad clearance for a KRT via, in millimetres.
    pub same_net_pad_clearance_mm: f64,
    /// Enforce the board's declared minimum track/via sizes strictly.
    pub strict_sizes: bool,
    /// The engine's net ordering (`mps`, `inside_out`, `original`, `bus`), or
    /// the engine's own default when absent. Which one routes a board without a
    /// via in a pad is not predictable, so a failed run is retried with the
    /// others (see `route`).
    #[serde(default)]
    pub ordering: Option<String>,
    /// Optional KRT net-name patterns to route in this pass. Empty means all
    /// nets. This enables an agent to complete and preserve bounded batches,
    /// then import the candidate and continue with the remaining nets.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net_patterns: Vec<String>,
    /// Existing nets KRT may rip up and reroute if they block a selected net.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rip_existing_net_patterns: Vec<String>,
    /// Preserve each completed group of selected nets when routing a large
    /// board. The output remains diagnostic until the normal release gates
    /// pass.
    #[serde(default)]
    pub checkpoint_batch_size: usize,
    /// The engine's via cost. Absent, the helper prices vias at 1000 first,
    /// to keep signals on one layer, and retries at the engine's default; set,
    /// every attempt uses this cost (absmach/synth#434).
    #[serde(default)]
    pub via_cost: Option<u32>,
    /// Optional KRT maze-grid step, in millimetres. A finer grid can align
    /// off-grid package pads without relaxing track or clearance floors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_step_mm: Option<f64>,
    /// Diagnose-speed routing: one KRT pass at `--quick 2`, without the
    /// via-cost ladder, the perimeter retry, Synth's net-order retries or the
    /// engine's shipping-polish laps.
    ///
    /// A fast board is review material, never fabrication-ready: `--quick`
    /// explicitly omits the passes that make a board shippable. The seed
    /// routes are for finding where a dense board congests (the class C/D
    /// qualification boards) before paying for a full route.
    #[serde(default)]
    pub fast: bool,
}

impl Default for KiCadRoutingToolsOptions {
    fn default() -> Self {
        Self {
            escalation: KrtEscalation::Board,
            fab_tier: "auto".to_string(),
            fab_overrides: None,
            same_net_pad_clearance_mm: 0.1,
            strict_sizes: true,
            ordering: None,
            net_patterns: Vec::new(),
            rip_existing_net_patterns: Vec::new(),
            checkpoint_batch_size: 0,
            via_cost: None,
            grid_step_mm: None,
            fast: false,
        }
    }
}

/// A finding of the board check the design's author has accepted with an
/// `override`: one code between the parts named, never a whole check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverriddenFinding {
    /// KiCad's violation type, e.g. `courtyards_overlap`.
    pub code: String,
    /// The reference designators the finding is between.
    pub parts: Vec<String>,
    /// For a finding against a limit the design states for itself
    /// (`synth_validate::LIMIT_FINDINGS`): the size, in nanometres, the
    /// board's own copper is accepted down to. `parts` then holds the limit's
    /// name and that size as written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_least_nm: Option<i64>,
}

impl OverriddenFinding {
    /// Whether this accepts a finding of `code` between `parts`: the same
    /// code and the same parts, in any order.
    #[must_use]
    pub fn accepts(&self, code: &str, parts: &[String]) -> bool {
        self.at_least_nm.is_none()
            && self.code == code
            && self.parts.len() == parts.len()
            && self.parts.iter().all(|part| parts.contains(part))
            && parts.iter().all(|part| self.parts.contains(part))
    }
}

/// One package to escape before the general router sees the board, and how.
///
/// Carried by reference designator, which is what the engine takes and what
/// the design wrote. A request here is not a claim that the package needs an
/// escape — a design may ask for one on a part the geometry would not have
/// selected, and that is the point of being able to say so.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EscapeRequest {
    /// Reference designator of the package to escape.
    pub refdes: String,
    /// Engine the design asked for, as the engine spells it. `None` leaves
    /// the choice to the adapter's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// Copper layers the escape may route onto. Empty leaves it to the
    /// engine, which distributes across whatever the board has.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<String>,
}

/// Fabrication policy decisions that are not derivable from the board.
///
/// Via-in-pad is the one that matters, and it is two facts rather than one:
/// whether the process can fill and cap a via inside an SMD pad, and whether
/// this board is permitted to use one. Conflating them is how a board ends up
/// approved for a process that would bridge it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FabricationPolicy {
    /// Permit vias inside SMD pads. Defaults to false: a board that has not
    /// been explicitly approved for via-in-pad is not one.
    ///
    /// The resolved permission, not the capability. It is granted either by
    /// [`Self::grant_via_in_pad`], when the board declares it needs via-in-pad
    /// and the process offers it, or by an explicit operator override, which
    /// outranks the profile because a human has taken responsibility for the
    /// panel.
    pub allow_via_in_pad: bool,
    /// Whether the declared process fills and caps a via inside an SMD pad.
    ///
    /// Read from the manufacturer profile, so it describes the fab rather than
    /// the design. Absent from policies serialised before the capability
    /// existed, and absence reads as "not offered".
    #[serde(default)]
    pub process_fills_via_in_pad: bool,
    /// Whether the manufacturer's assembly places parts on both sides, from
    /// the profile. Absent from older policies, where absence reads as "not
    /// offered".
    #[serde(default)]
    pub process_offers_double_sided_assembly: bool,
    /// How far a filled and capped via's land exceeds its drill, in
    /// nanometres, from the manufacturer profile; `0` where the process does
    /// not offer via-in-pad.
    #[serde(default)]
    pub via_in_pad_land_extra_nm: i64,
    /// Minimum acceptable drill of a filled and capped via-in-pad, in
    /// nanometres, from the manufacturer profile; `0` where it is the same as
    /// [`Self::min_drill_diameter_nm`].
    #[serde(default)]
    pub via_in_pad_min_drill_nm: i64,
    /// Minimum acceptable copper width, in nanometres.
    pub min_track_width_nm: i64,
    /// Minimum acceptable copper clearance between distinct nets, in nm.
    pub min_clearance_nm: i64,
    /// Minimum acceptable drill diameter, in nanometres.
    pub min_drill_diameter_nm: i64,
    /// Minimum annular ring — copper radius minus drill radius — in nm.
    ///
    /// Carried so the escape check can size a via from the process rather
    /// than from an assumption; it is a profile rule, not a board one.
    pub min_annular_ring_nm: i64,
    /// Minimum copper-to-board-edge clearance, in nanometres.
    ///
    /// KiCad enforces this through a custom `.kicad_dru` rule, which Specctra
    /// DSN export does not carry, so an external engine never learned it and
    /// routed up to the outline. FreeRouting 2.5.0 and later accept it as a
    /// router setting, so it is passed explicitly; older versions ignore the
    /// flag. Absent from policies serialised before this field existed.
    #[serde(default = "default_min_copper_to_edge_nm")]
    pub min_copper_to_edge_nm: i64,
    /// Named parts of the board with limits of their own (`area "…" { … }`).
    /// Copper with any part in one is judged by the limits it states, in
    /// place of the board-wide ones above. The exported rule file says the
    /// same to KiCad and to the router; this is how the independent gate and
    /// the escape analysis learn it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub areas: Vec<synth_ir::LimitArea>,
}

/// JLCPCB's standard tier, matching `ManufacturerProfile`.
///
/// A policy serialised before the field existed described a process with a
/// real edge clearance, so the default has to be that floor rather than `0`,
/// which would read as "copper may touch the outline".
const fn default_min_copper_to_edge_nm() -> i64 {
    300_000
}

impl Default for FabricationPolicy {
    fn default() -> Self {
        // JLCPCB's standard hobbyist tier, matching `ManufacturerProfile`.
        Self {
            allow_via_in_pad: false,
            process_fills_via_in_pad: false,
            process_offers_double_sided_assembly: false,
            via_in_pad_land_extra_nm: 0,
            via_in_pad_min_drill_nm: 0,
            min_track_width_nm: 127_000,
            min_clearance_nm: 127_000,
            min_drill_diameter_nm: 300_000,
            min_annular_ring_nm: 130_000,
            min_copper_to_edge_nm: default_min_copper_to_edge_nm(),
            areas: Vec::new(),
        }
    }
}

impl FabricationPolicy {
    /// The routing floor a named manufacturer profile imposes.
    ///
    /// The board's declared manufacturer is a *process* choice, and the
    /// minimums that follow from it are what the independent gate and the
    /// escape analysis must enforce. Using a built-in default for every board
    /// meant a design that legitimately declares 0.2 mm vias was judged
    /// against a floor it never agreed to.
    #[must_use]
    pub fn from_profile(profile: &synth_drc::ManufacturerProfile) -> Self {
        Self {
            allow_via_in_pad: false,
            process_fills_via_in_pad: profile.via_in_pad,
            process_offers_double_sided_assembly: profile.double_sided_assembly,
            via_in_pad_land_extra_nm: profile.via_in_pad_land_extra_nm,
            via_in_pad_min_drill_nm: profile.via_in_pad_min_drill_nm,
            min_track_width_nm: profile.min_trace_width_nm,
            // What the router works to. The fabricator's own minimum is
            // finer and is the checker's floor, not the router's target.
            min_clearance_nm: profile.routing_clearance_nm(),
            min_drill_diameter_nm: profile.min_drill_diameter_nm,
            min_annular_ring_nm: profile.min_annular_ring_nm,
            min_copper_to_edge_nm: profile.min_copper_to_edge_nm,
            areas: Vec::new(),
        }
    }

    /// The smallest hole a filled and capped via-in-pad may have: the
    /// process's own floor for one where it states a finer one, and the
    /// ordinary [`Self::min_drill_diameter_nm`] otherwise.
    #[must_use]
    pub fn via_in_pad_drill_nm(&self) -> i64 {
        if self.via_in_pad_min_drill_nm > 0 {
            self.via_in_pad_min_drill_nm.min(self.min_drill_diameter_nm)
        } else {
            self.min_drill_diameter_nm
        }
    }

    /// [`Self::from_profile`] for a profile name (`jlcpcb`, `pcbway`, ...).
    ///
    /// An unrecognised name resolves to the JLC standard tier, which is what
    /// `ManufacturerProfile::from_name` does, so an unspecified manufacturer
    /// and an unknown one behave the same and neither silently widens the
    /// floor.
    #[must_use]
    pub fn from_profile_name(name: &str) -> Self {
        Self::from_profile(&synth_drc::ManufacturerProfile::from_name(name))
    }

    /// Grant via-in-pad because the board declared it needs one.
    ///
    /// Returns whether the *process* offers the capability, not whether the
    /// permission ended up set. A board cannot approve its own fabrication:
    /// asking for via-in-pad on a tier that does not fill and cap it grants
    /// nothing, and the caller turns that `false` into a diagnostic naming
    /// the escape arithmetic.
    ///
    /// Adds to the permission rather than replacing it. An operator who
    /// passed `--krt-allow-via-in-pad` has already set it, and
    /// [`RouteRequest::use_profile_floor`] deliberately carries that across a change
    /// of profile; assigning here would revoke it precisely when the tier
    /// cannot fill, which is the case the override exists for. The returned
    /// capability stays a statement about the process either way, so an
    /// overridden run is still reported as unmet.
    pub fn grant_via_in_pad(&mut self) -> bool {
        let offered = self.process_fills_via_in_pad;
        self.allow_via_in_pad |= offered;
        offered
    }
}

impl RouteRequest {
    /// Grant the fabrication processes the board declares it needs.
    ///
    /// Returns the requirements the declared process does not offer, so the
    /// caller can say so. Lives here rather than in a caller because there
    /// are three — the CLI and both MCP routing entry points — and a
    /// requirement honoured in only one of them is a permission the other two
    /// silently withhold.
    ///
    /// Call after [`Self::use_profile_floor`]: the capability comes from the
    /// profile, so granting against a stale floor would answer about the
    /// wrong process.
    pub fn use_board_process_requirements(
        &mut self,
        board: &synth_ir::Board,
    ) -> Vec<synth_ir::ProcessRequirement> {
        let mut unmet = Vec::new();
        for requirement in &board.required_processes {
            let granted = match requirement {
                synth_ir::ProcessRequirement::ViaInPad => self.policy.grant_via_in_pad(),
                synth_ir::ProcessRequirement::DoubleSidedAssembly => {
                    self.policy.process_offers_double_sided_assembly
                }
            };
            if !granted {
                unmet.push(*requirement);
            }
        }
        unmet
    }

    /// Whether Tau can honour this escape from the footprint's mounted side.
    /// Every requested layer must be reachable through a connected sequence
    /// of granted via spans, not merely appear as an endpoint somewhere.
    pub(crate) fn tau_escapes(
        &self,
        escape: &EscapeRequest,
        footprint_layer: Option<&str>,
    ) -> bool {
        if escape.method.as_deref() != Some("underpad") {
            return false;
        }
        if escape.layers.is_empty() {
            return true;
        }
        let (Some(start), Some(grant)) = (footprint_layer, self.tau_span_vias.as_ref()) else {
            return false;
        };
        if grant.through {
            return true;
        }

        let mut reached = std::collections::BTreeSet::from([start]);
        loop {
            let old_len = reached.len();
            for via in &grant.types {
                if reached.contains(via.span.from.as_str()) {
                    reached.insert(via.span.to.as_str());
                }
                if reached.contains(via.span.to.as_str()) {
                    reached.insert(via.span.from.as_str());
                }
            }
            if reached.len() == old_len {
                break;
            }
        }
        escape
            .layers
            .iter()
            .all(|layer| reached.contains(layer.as_str()))
    }

    /// An explicit engine selection must still honour the package contract.
    /// Net-wide layer pins cannot express the first transition from a pad.
    pub(crate) fn check_package_escapes(&self, engine: RouterEngine) -> Result<(), RouterFailure> {
        if engine == RouterEngine::KiCadRoutingTools {
            return Ok(());
        }
        // Layered under-pad escapes depend on the mounted side of the actual
        // footprint. Read the board once; if it cannot be parsed or the named
        // footprint is absent, fail closed and leave the request unsupported.
        let needs_escape_side = engine == RouterEngine::Tau
            && self
                .escapes
                .iter()
                .any(|e| !self.escapes_off.contains(&e.refdes) && !e.layers.is_empty());
        let tau_board = needs_escape_side
            .then(|| std::fs::read_to_string(&self.board_path).ok())
            .flatten()
            .and_then(|text| crate::pcb_read::PcbBoard::parse(&text).ok());
        let tau_can = |e: &EscapeRequest| {
            if engine != RouterEngine::Tau {
                return false;
            }
            let side = if e.layers.is_empty() {
                None
            } else {
                tau_board
                    .as_ref()
                    .and_then(|board| board.footprints.iter().find(|f| f.reference == e.refdes))
                    .map(|footprint| footprint.layer.as_str())
            };
            self.tau_escapes(e, side)
        };
        if let Some(escape) = self.escapes.iter().find(|e| {
            (e.method.is_some() || !e.layers.is_empty())
                && !self.escapes_off.contains(&e.refdes)
                && !tau_can(e)
        }) {
            return Err(RouterFailure::for_stage(
                engine,
                RouterStage::Capability,
                RouterFailureReason::Unsupported,
                format!(
                    "{} cannot enforce the requested package escape for {} (method {}, layers {})",
                    engine.as_str(),
                    escape.refdes,
                    escape.method.as_deref().unwrap_or("automatic"),
                    if escape.layers.is_empty() {
                        "automatic".to_string()
                    } else {
                        escape.layers.join(", ")
                    },
                ),
            )
            .with_remediation("select --router kicad-routing-tools to honour the package escape"));
        }
        Ok(())
    }

    /// Take the findings the design accepts with `override` from the board.
    ///
    /// Only the codes an author may override are taken, and only with a
    /// reason given: the same test the validator applies, so the routing
    /// gate accepts exactly what the validator reports as accepted.
    pub fn use_board_overrides(&mut self, board: &synth_ir::Board) {
        self.overrides = board
            .waivers
            .iter()
            .filter(|waiver| waiver.overrides && !waiver.reason.trim().is_empty())
            .filter_map(|waiver| {
                // Copper under a limit the design states for itself: taken
                // only as the validator accepts it, with the size it names.
                let at_least_nm =
                    match synth_validate::limit_override(board, &waiver.code, &waiver.target) {
                        Some(Ok((_, size_nm))) => Some(size_nm),
                        Some(Err(_)) => return None,
                        None => None,
                    };
                let accepted = at_least_nm.is_some()
                    || synth_validate::overridable(&waiver.code, &waiver.target);
                accepted.then(|| OverriddenFinding {
                    code: waiver.code.clone(),
                    parts: synth_validate::override_parts(&waiver.target)
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    at_least_nm,
                })
            })
            .collect();
    }

    /// Take the per-package escape intent the board declared.
    ///
    /// Lives here for the reason [`Self::use_board_process_requirements`]
    /// does: there are four routing entry points, and an intent honoured by
    /// one of them is a declaration the other three ignore.
    pub fn use_board_escapes(&mut self, board: &synth_ir::Board) {
        self.escapes.clear();
        self.escapes_off.clear();
        for component in &board.components {
            let Some(intent) = &component.escape else {
                continue;
            };
            if intent.off {
                self.escapes_off.push(component.refdes.clone());
                continue;
            }
            self.escapes.push(EscapeRequest {
                refdes: component.refdes.clone(),
                method: intent.method.map(|m| m.as_source().to_string()),
                layers: intent.layers.clone(),
            });
        }
    }

    /// Take the layer pins the board's netclasses declare.
    ///
    /// For the same reason as [`Self::use_board_escapes`]: every routing entry
    /// point calls this, so no path routes a pinned net wherever it likes.
    pub fn use_board_layer_pins(&mut self, board: &synth_ir::Board) {
        self.net_layers = board
            .nets
            .iter()
            .filter_map(|net| {
                let class = board
                    .netclasses
                    .iter()
                    .find(|c| Some(c.name.as_str()) == net.netclass.as_deref())?;
                (!class.layers.is_empty()).then(|| NetLayers {
                    net: net.name.clone(),
                    layers: class.layers.clone(),
                })
            })
            .collect();
    }

    /// Take the declared differential pairs the verdict must enforce.
    ///
    /// Carried by net name with the declared `max_skew`, so the independent
    /// validation pass — which reads only the delivered board — can re-derive
    /// each pair's skew from the copper and block a pair outside its budget.
    /// Lives here for the reason [`Self::use_board_escapes`] does: there are
    /// several routing entry points, and a declaration honoured by only one of
    /// them is a pair the others silently release.
    pub fn use_board_diff_pairs(&mut self, board: &synth_ir::Board) {
        self.diff_pairs = synth_ir::resolve_pairs_with_budgets(board)
            .into_iter()
            .map(|(pair, budget)| {
                let name_of = |net: synth_ir::NetId| {
                    board
                        .nets
                        .iter()
                        .find(|net_ir| net_ir.id == net)
                        .map_or_else(String::new, |net_ir| net_ir.name.clone())
                };
                DiffPairRequest {
                    positive: name_of(pair.positive_net),
                    negative: name_of(pair.negative_net),
                    max_skew_nm: budget,
                }
            })
            .filter(|pair| !pair.positive.is_empty() && !pair.negative.is_empty())
            .collect();
        // A class with a skew budget is a match group for the tuning pass.
        // Taken here so every entry point that enforces the pairs also tunes.
        self.match_groups = board
            .netclasses
            .iter()
            .filter_map(|class| {
                let max_skew = class.max_skew?;
                let nets: Vec<String> = board
                    .nets
                    .iter()
                    .filter(|net| net.netclass.as_deref() == Some(class.name.as_str()))
                    .map(|net| net.name.clone())
                    .collect();
                (nets.len() >= 2).then(|| crate::length_tune::MatchGroupRequest {
                    name: class.name.clone(),
                    nets,
                    max_skew_nm: max_skew.0,
                    target_length_nm: class.target_length.map(|l| l.0),
                    reference: class.length_reference.clone(),
                })
            })
            .collect();
        self.length_delay = synth_geometry::StackupProfile::declared(board)
            .map(|stackup| crate::length_tune::delay_model(&stackup));
    }

    /// Adopt the fabrication floor a manufacturer profile imposes.
    ///
    /// Keeps whatever via-in-pad permission was already granted: an operator
    /// override is a promise about the panel, not a profile rule, so it is not
    /// reset here. The *capability* is rebuilt from the new profile, because
    /// that one does describe the process being named.
    ///
    /// Resolved against the board's copper count, as every other consumer of
    /// the profile is: a tier the fabricator does not sell at that count
    /// gives the conservative floor, so a 2-layer board naming `jlc-advanced`
    /// is not routed and gated against a 0.2 mm drill nobody will drill.
    pub fn use_profile_floor(&mut self, manufacturer: &str, layers: u32) {
        let allow_via_in_pad = self.policy.allow_via_in_pad;
        let profile = synth_drc::ManufacturerProfile::for_layers(manufacturer, layers);
        self.clearance_floor_nm =
            (profile.min_copper_clearance_nm > 0).then_some(profile.min_copper_clearance_nm);
        self.policy = FabricationPolicy::from_profile(&profile);
        self.policy.allow_via_in_pad = allow_via_in_pad;
        self.profile_name = manufacturer.to_string();
        self.profile = None;
    }

    /// Adopt the fabrication floor of the limits `board` is held to: the
    /// manufacturer it names, else the limits it states for itself, else the
    /// default profile (`ManufacturerProfile::resolve_for_board`). The router
    /// then works to the same numbers the exported rules and the checks do.
    ///
    /// Like [`Self::use_profile_floor`] it keeps a via-in-pad permission
    /// already granted. The profile is carried on the request, since limits a
    /// design states cannot be found again from a name.
    pub fn use_board_floor(&mut self, board: &synth_ir::Board) {
        let allow_via_in_pad = self.policy.allow_via_in_pad;
        let profile = synth_drc::ManufacturerProfile::for_board(board);
        self.clearance_floor_nm =
            (profile.min_copper_clearance_nm > 0).then_some(profile.min_copper_clearance_nm);
        self.policy = FabricationPolicy::from_profile(&profile);
        self.policy.allow_via_in_pad = allow_via_in_pad;
        self.policy.areas.clone_from(&board.areas);
        // A built-in profile is recorded by the name the board gave it, as
        // before; limits from the source by the name that says so.
        self.profile_name = match &board.manufacturer {
            Some(declared) if board.manufacturer_def().is_none() => declared.clone(),
            None if board.limits.is_empty() => "jlc-standard".to_string(),
            _ => profile.name.clone(),
        };
        self.profile = Some(profile);
    }

    /// The manufacturer profile this request is routed and judged against,
    /// for a board of `layers`: the one [`Self::use_board_floor`] resolved,
    /// else the built-in profile [`Self::profile_name`] names.
    #[must_use]
    pub fn fabrication_profile(&self, layers: u32) -> synth_drc::ManufacturerProfile {
        self.profile.clone().unwrap_or_else(|| {
            synth_drc::ManufacturerProfile::for_layers(&self.profile_name, layers)
        })
    }
}

/// Experimental two-layer profile for an explicitly tight reversible USB pair.
/// The design supplies skew, clearance and trace width. The profile uses one
/// width as the largest coupled gap and caps exposed runs at 3 mm per path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanarUsb {
    pub legs: [synth_ir::UsbLeg; 2],
    pub max_skew_nm: i64,
    pub min_gap_nm: i64,
    pub max_gap_nm: i64,
    pub max_uncoupled_nm: i64,
}

impl PlanarUsb {
    fn resolve(board: &synth_ir::Board, pair: &synth_ir::DiffPair) -> Option<Self> {
        if board.layers != 2
            || pair.couple != Some(synth_ir::Couple::Tight)
            || pair.impedance.is_some()
        {
            return None;
        }
        let [(p, Some(a)), (n, Some(b))] = board.diff_pair_legs(pair) else {
            return None;
        };
        let width = board.declared_trace_width(a)?;
        if p != a.name || n != b.name || a.id == b.id || width != board.declared_trace_width(b)? {
            return None;
        }
        let positive = synth_ir::UsbLeg::resolve(board, a, true)?;
        let negative = synth_ir::UsbLeg::resolve(board, b, false)?;
        if positive.connector != negative.connector
            || positive.tap.0 != negative.tap.0
            || positive.sink.0 != negative.sink.0
        {
            return None;
        }
        Some(Self {
            legs: [positive, negative],
            max_skew_nm: pair.max_skew?.0,
            min_gap_nm: board
                .declared_clearance(a)?
                .0
                .max(board.declared_clearance(b)?.0),
            max_gap_nm: width.0,
            max_uncoupled_nm: 3_000_000,
        })
    }
}

/// The pre-route contract shared by `synth routing-rules` and router requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutingRules {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planar_usb: Vec<PlanarUsb>,
    pub dielectric_nm: i64,
    pub layers: u32,
    pub medium_nm: i64,
    pub nets: std::collections::BTreeMap<String, NetRule>,
    pub return_metric: String,
    pub schema: String,
    pub via_clearance_nm: i64,
}

/// Design minima in addition to the fabrication and KiCad project floors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetRule {
    /// Explicit track permissions. An absent pin inherits the project layers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub track_layers: Vec<String>,
    pub ampacity_width_nm: Option<i64>,
    pub id: u32,
    pub role: synth_drc::ReturnViaRole,
    pub trace_width_nm: Option<i64>,
}

impl RoutingRules {
    #[must_use]
    pub fn for_board(board: &synth_ir::Board) -> Self {
        let stackup = synth_geometry::StackupProfile::for_board(board);
        let roles = synth_drc::return_via_roles(board);
        let nets = board
            .nets
            .iter()
            .map(|net| {
                let class = board
                    .netclasses
                    .iter()
                    .find(|class| Some(&class.name) == net.netclass.as_ref());
                (
                    net.name.clone(),
                    NetRule {
                        track_layers: class.map_or_default(|c| c.layers.clone()),
                        id: net.id.0,
                        role: roles[&net.id],
                        trace_width_nm: class.and_then(|c| c.trace_width).map(|w| w.0),
                        ampacity_width_nm: class
                            .and_then(|c| synth_drc::class_ampacity_width_nm(board, c)),
                    },
                )
            })
            .collect();
        Self {
            planar_usb: board
                .diff_pairs
                .iter()
                .filter_map(|p| PlanarUsb::resolve(board, p))
                .collect(),
            schema: "synth.routing-rules.v1".into(),
            layers: board.layers,
            return_metric: "per_axis".into(),
            dielectric_nm: synth_drc::return_via_dielectric_nm(&stackup),
            via_clearance_nm: synth_drc::RETURN_VIA_CLEARANCE_NM,
            medium_nm: synth_drc::MEDIUM_EDGE_WINDOW_NM,
            nets,
        }
    }
}

/// Per-run drill schedule supplied by the operator. Coordinates and
/// dimensions follow Tau's project contract, in nanometres.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TauSpanVias {
    pub through: bool,
    pub types: Vec<TauDrill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TauDrill {
    pub kind: TauDrillKind,
    pub span: TauSpan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TauDrillKind {
    Micro,
    Blind,
    Buried,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TauSpan {
    pub from: String,
    pub to: String,
    pub diameter: i64,
    pub drill: i64,
}

/// One routing request: a board on disk, an engine, and the bounds to run
/// it under.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteRequest {
    /// The un-routed KiCad PCB produced by Synth's export boundary.
    pub board_path: PathBuf,
    /// Directory the routed candidate, reports, and logs are written to.
    pub out_dir: PathBuf,
    /// File-name stem, normally the design name.
    pub stem: String,
    pub engine: RouterEngine,
    pub limits: RouterLimits,
    pub freerouting: FreeroutingOptions,
    #[serde(default)]
    pub fastroute: FastrouteOptions,
    #[serde(default)]
    pub oxitrace: OxitraceOptions,
    #[serde(default)]
    pub trouting: TroutingOptions,
    #[serde(default)]
    pub pcb_router: PcbRouterOptions,
    /// Compiler output for engines that consume net-specific routing rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_rules: Option<RoutingRules>,
    /// Explicit non-through spans for Tau on a compatible HDI stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tau_span_vias: Option<TauSpanVias>,
    pub kicad_routing_tools: KiCadRoutingToolsOptions,
    /// Fabrication policy applied during independent validation.
    pub policy: FabricationPolicy,
    /// Packages the design asked to have escaped, and how. Empty means the
    /// design said nothing, and the dense grid arrays are escaped anyway.
    #[serde(default)]
    pub escapes: Vec<EscapeRequest>,
    /// Packages the design asked to leave unescaped (`escape { off }`),
    /// which overrides geometric selection.
    #[serde(default)]
    pub escapes_off: Vec<String>,
    /// Findings of the board check the design's author accepted with an
    /// `override`. The routed board is not held back for these, and for no
    /// other finding.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<OverriddenFinding>,
    /// The smallest gap between copper the board's manufacturer makes, in
    /// nanometres. An overridden pad gap is accepted only at or above it,
    /// and not at all while it is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance_floor_nm: Option<i64>,
    /// Name of the manufacturing profile the board was exported against,
    /// recorded in provenance.
    pub profile_name: String,
    /// The profile itself, where it was resolved from the board
    /// ([`Self::use_board_floor`]). `None` leaves `profile_name` to name a
    /// built-in one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<synth_drc::ManufacturerProfile>,
    /// SHA-256 of the exported board, recorded as the router input hash.
    pub input_hash: String,
    /// Source revision the board was compiled from, when known.
    pub source_revision: Option<String>,
    /// Nets to reserve routes for first, hardest first.
    ///
    /// Retry advice from a prior run on this board: the run that failed on
    /// these nets recorded them, and this run starts from that order. Carried
    /// on the request rather than only printed, so a retry actually starts
    /// from it. Empty when there is no advice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub routing_order: Vec<String>,
    /// Nets the design's DRC treats as ground by topology or pin name, which a
    /// board file alone cannot show. The island repair uses them, with the name
    /// rule, to find the ground pour and the signal vias that need a return.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ground_nets: Vec<String>,
    /// The nets whose layer changes must keep a ground return via: differential,
    /// clock, RF, analog and switching nets. `None` holds every signal net to
    /// it; `Some` lists any other net's missing return via as an advisory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub return_via_critical_nets: Option<Vec<String>>,
    /// The nets that declare `edge_rate medium` and that nothing else proves fast:
    /// they keep the return via, and look for it in the wider medium-edge window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub return_via_medium_nets: Vec<String>,
    /// Opt-in: a missing return via beside a fine-pitch pad row is listed with
    /// the breakout wording. Every missing return via is an advisory, so this
    /// selects the wording only and does not change the verdict.
    #[serde(default)]
    pub fine_pitch_return_via_advisory: bool,
    /// Nets the design pins to copper layers (`netclass { layers … }`), by
    /// name, with the layers each may use. An engine that supports the
    /// constraint routes these on their layers before anything else and the
    /// routed copper is checked against the same pin afterwards
    /// (`E-SYNTH-DRC-023`). KiCadRoutingTools takes it as `--net-layers`;
    /// FreeRouting and FastRoute as `(use_layer …)` on the net's DSN class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub net_layers: Vec<NetLayers>,
    /// Where the engines and their runtimes are found.
    ///
    /// Read from the environment when the request is built; a caller with
    /// explicit settings overwrites fields here instead of exporting them.
    /// Never serialised: these are machine-local paths, not part of the
    /// routing contract, and a deserialised request re-reads its own
    /// environment.
    #[serde(skip_serializing, default = "crate::tools::ToolPaths::from_env")]
    pub tools: crate::tools::ToolPaths,

    /// The copper layer count the compiled board declares, when the caller
    /// knows it.
    ///
    /// The exported board file *should* say the same thing, and the escape
    /// analysis normally reads it from there. Recording the declaration
    /// anyway gives the advice a source of truth that cannot disagree with
    /// the file it was written into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_layers: Option<u32>,
    /// The declared `diff_pair` requests, by net name with the declared
    /// `max_skew`. The verdict re-derives each pair's intra-pair skew from the
    /// delivered copper and blocks a pair outside its budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diff_pairs: Vec<DiffPairRequest>,
    /// Netclasses with a `max_skew`, by member net name, that the
    /// length-tuning pass matches with meanders after routing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub match_groups: Vec<crate::length_tune::MatchGroupRequest>,
    /// Per-layer propagation delay from a declared stackup: tuning then
    /// matches delay instead of length.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_delay: Option<crate::length_tune::DelayModel>,
}

/// One net's layer pin: the copper layers it may be routed on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetLayers {
    pub net: String,
    pub layers: Vec<String>,
}

/// One declared differential pair, as the routing verdict must enforce it.
///
/// The request carries the pair by net *name* — what the exported board file
/// and the independent connectivity pass key copper on — because the verdict
/// never consults the IR; it re-derives everything from the delivered copper.
/// The declared `max_skew` travels with the pair: a pair whose halves differ
/// by more than it blocks the release, in the same verdict pipeline as the
/// return-via blockers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffPairRequest {
    /// Net name of the positive half.
    pub positive: String,
    /// Net name of the negative half.
    pub negative: String,
    /// The length the halves may differ by, in nanometres. `None` records the
    /// pair but sets no budget, so no skew is enforced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_skew_nm: Option<i64>,
}

impl DiffPairRequest {
    /// Whether the pair declares a skew budget at all.
    #[must_use]
    pub fn declares_skew(&self) -> bool {
        self.max_skew_nm.is_some_and(|nm| nm > 0)
    }
}

impl RouteRequest {
    /// The Synth baseline: the un-routed export, preserved verbatim.
    ///
    /// Written before the engine starts and never overwritten afterwards.
    /// On every failure path the baseline is still the delivered board,
    /// which is the property that makes a failed run recoverable rather
    /// than destructive.
    #[must_use]
    pub fn baseline_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.synth.kicad_pcb", self.stem))
    }

    /// The routed candidate the engine writes, before validation.
    #[must_use]
    pub fn candidate_path(&self) -> PathBuf {
        self.out_dir.join(format!(
            "{}.{}.kicad_pcb",
            self.stem,
            self.engine.artifact_tag()
        ))
    }

    /// A Tau board returned after its search was stopped before completion.
    #[must_use]
    pub fn partial_candidate_path(&self) -> PathBuf {
        self.work_dir()
            .join(format!("{}.partial.kicad_pcb", self.stem))
    }

    /// The router's own run record, when it produces one.
    #[must_use]
    pub fn router_report_path(&self) -> PathBuf {
        self.out_dir
            .join(format!("{}.{}.json", self.stem, self.engine.artifact_tag()))
    }

    /// FreeRouting session log.
    #[must_use]
    pub fn session_log_path(&self) -> PathBuf {
        self.out_dir
            .join(format!("{}.{}.log", self.stem, self.engine.artifact_tag()))
    }

    /// FreeRouting's Specctra session result.
    ///
    /// Kept separate from [`Self::session_log_path`] deliberately: that path
    /// holds the engine's console output, and writing the SES there too meant
    /// one overwrote the other and the actual route was lost.
    #[must_use]
    pub fn ses_path(&self) -> PathBuf {
        self.out_dir
            .join(format!("{}.{}.ses", self.stem, self.engine.artifact_tag()))
    }

    /// KiCadRoutingTools JSON summary.
    #[must_use]
    pub fn krt_stats_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.krt-stats.json", self.stem))
    }

    /// Synth's own normalized run record — the machine-readable answer to
    /// "which router, which version, which settings, what did it produce".
    #[must_use]
    pub fn report_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.routing.json", self.stem))
    }

    /// Compact quality verdict: connected, DRC-clean, and with what counts.
    #[must_use]
    pub fn quality_report_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.quality.json", self.stem))
    }

    /// Independent connectivity findings.
    #[must_use]
    pub fn connectivity_report_path(&self) -> PathBuf {
        self.out_dir
            .join(format!("{}.connectivity.json", self.stem))
    }

    /// `kicad-cli pcb drc` JSON report.
    #[must_use]
    pub fn drc_report_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.drc.json", self.stem))
    }

    /// Scratch directory for intermediate engine artifacts.
    #[must_use]
    pub fn work_dir(&self) -> PathBuf {
        self.out_dir
            .join(format!("{}.{}.work", self.stem, self.engine.artifact_tag()))
    }

    /// The project file that belongs to the preserved baseline.
    ///
    /// A `.kicad_pcb` does not carry its own design rules or net classes;
    /// they live in the sibling `.kicad_pro`, which tools find by replacing
    /// the board's extension. The baseline is named `<stem>.synth.kicad_pcb`
    /// while the exported project is `<stem>.kicad_pro`, so without a copy
    /// under this name the router looks for `<stem>.synth.kicad_pro`, finds
    /// nothing, and routes against its own defaults.
    #[must_use]
    pub fn baseline_project_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.synth.kicad_pro", self.stem))
    }

    /// The custom design rules that belong to the preserved baseline.
    ///
    /// Found the same way as the project: KiCad and KiCadRoutingTools read
    /// `<board stem>.kicad_dru`. The export writes `<stem>.kicad_dru`, so the
    /// router, handed `<stem>.synth.kicad_pcb`, found no rules file and routed
    /// without every rule Synth writes there. On the buck qualification board
    /// it laid a PG via 0.21 mm from a GND via, where the board's voltage
    /// rule asks for 0.3 mm, and KiCad DRC failed the route.
    #[must_use]
    pub fn baseline_rules_path(&self) -> PathBuf {
        self.out_dir.join(format!("{}.synth.kicad_dru", self.stem))
    }

    /// Copy the un-routed export to the baseline path.
    ///
    /// Fails loudly rather than continuing: routing a board whose baseline
    /// was not preserved would leave a failed run with nothing to fall
    /// back to, which is the one outcome the baseline exists to prevent.
    ///
    /// The sibling project is copied too, and a failure there is reported
    /// rather than swallowed. Whether a project *exists* is the optional
    /// part: a board exported without one still routes, against the engine's
    /// defaults. A project that exists and cannot be copied is the opposite
    /// case — the router then reads no project and silently falls back to
    /// those same defaults, which is the behaviour this copy exists to
    /// prevent, and it would do so while reporting success.
    pub fn preserve_baseline(&self) -> Result<(), RouterFailure> {
        self.copy_baseline()?;
        // A part's thermal holes are opened to what the board can be drilled
        // at before any route, in the board every route starts from and is
        // compared with: the lands grow with the holes, and a track laid at
        // the clearance from the old land would stand too close to the new.
        crate::island_vias::open_fine_thermal_holes(&self.baseline_path())
            .map(|_| ())
            .map_err(|detail| RouterFailure::io(self.engine, detail))
    }

    fn copy_baseline(&self) -> Result<(), RouterFailure> {
        if self.board_path == self.baseline_path() {
            return Ok(());
        }
        // A portfolio runs each engine in its own subdirectory, so the
        // baseline's parent may not exist yet. Copying into a missing
        // directory fails, and the failure would be reported as the engine
        // crashing rather than as the setup it is.
        if let Some(parent) = self.baseline_path().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::copy(&self.board_path, self.baseline_path())
            .map(|_| ())
            .map_err(|e| {
                RouterFailure::io(
                    self.engine,
                    format!(
                        "could not preserve the un-routed export at {}: {e}",
                        self.baseline_path().display()
                    ),
                )
            })?;
        let exported_project = self.board_path.with_extension("kicad_pro");
        if exported_project.is_file() {
            std::fs::copy(&exported_project, self.baseline_project_path())
                .map(|_| ())
                .map_err(|e| {
                    RouterFailure::io(
                        self.engine,
                        format!(
                            "could not preserve the exported project at {}: {e}. \
                             The router reads the project beside the board it is \
                             given, so without this copy it would route against \
                             the engine's own defaults instead of the design \
                             rules the export wrote.",
                            self.baseline_project_path().display()
                        ),
                    )
                })?;
        }
        let exported_rules = self.board_path.with_extension("kicad_dru");
        if exported_rules.is_file() {
            std::fs::copy(&exported_rules, self.baseline_rules_path())
                .map(|_| ())
                .map_err(|e| {
                    RouterFailure::io(
                        self.engine,
                        format!(
                            "could not preserve the exported design rules at {}: {e}. \
                             The router reads the rules beside the board it is given, \
                             so without this copy it would route without them.",
                            self.baseline_rules_path().display()
                        ),
                    )
                })?;
        }
        Ok(())
    }

    /// The board a router should read: the preserved baseline, not the
    /// delivery path.
    ///
    /// Routing in place over the delivery path is what makes a failed run
    /// destructive; every adapter is handed this instead.
    #[must_use]
    pub fn router_input_path(&self) -> PathBuf {
        self.baseline_path()
    }
}

/// Convenience for tests and callers that only have a path in hand.
impl RouteRequest {
    /// Build a request with default limits and options.
    #[must_use]
    pub fn new(board_path: &Path, out_dir: &Path, engine: RouterEngine) -> Self {
        Self {
            board_path: board_path.to_path_buf(),
            out_dir: out_dir.to_path_buf(),
            stem: board_path
                .file_stem()
                .map_or_else(|| "board".to_string(), |s| s.to_string_lossy().into_owned()),
            engine,
            limits: RouterLimits::default(),
            freerouting: FreeroutingOptions::default(),
            fastroute: FastrouteOptions::default(),
            oxitrace: OxitraceOptions::default(),
            trouting: TroutingOptions::default(),
            pcb_router: PcbRouterOptions::default(),
            routing_rules: None,
            tau_span_vias: None,
            kicad_routing_tools: KiCadRoutingToolsOptions::default(),
            escapes: Vec::new(),
            escapes_off: Vec::new(),
            overrides: Vec::new(),
            clearance_floor_nm: None,
            policy: FabricationPolicy::default(),
            profile_name: "unspecified".to_string(),
            profile: None,
            input_hash: String::new(),
            source_revision: revision_from(std::env::var("SYNTH_SOURCE_REVISION").ok()),
            routing_order: Vec::new(),
            ground_nets: Vec::new(),
            return_via_critical_nets: None,
            return_via_medium_nets: Vec::new(),
            fine_pitch_return_via_advisory: false,
            net_layers: Vec::new(),
            tools: crate::tools::ToolPaths::from_env(),

            declared_layers: None,
            diff_pairs: Vec::new(),
            match_groups: Vec::new(),
            length_delay: None,
        }
    }

    /// Record the copper layer count the compiled board declares.
    ///
    /// The escape analysis reads the exported board's own layer list; this
    /// gives it the board's declaration to prefer when the two could
    /// disagree.
    pub fn use_board_layers(&mut self, layers: u32) -> &mut Self {
        self.declared_layers = Some(layers);
        self
    }
}

/// The source revision a caller names in `SYNTH_SOURCE_REVISION`, so the routing
/// report says which commit its board was built from. An empty value names none.
fn revision_from(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_source_revision_is_kept_and_a_blank_one_is_not() {
        assert_eq!(
            revision_from(Some(" abc123\n".into())).as_deref(),
            Some("abc123")
        );
        assert_eq!(revision_from(Some("  ".into())), None);
        assert_eq!(revision_from(None), None);
    }

    /// A scratch directory holding an exported board and, optionally, its
    /// sibling project.
    fn exported(label: &str, with_project: bool) -> (RouteRequest, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "synth-preserve-{}-{label}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let board = dir.join("demo.kicad_pcb");
        std::fs::write(&board, "(kicad_pcb)").expect("write board");
        if with_project {
            std::fs::write(dir.join("demo.kicad_pro"), "{}").expect("write project");
            std::fs::write(dir.join("demo.kicad_dru"), "(version 1)").expect("write rules");
        }
        let mut request = RouteRequest::new(&board, &dir, RouterEngine::KiCadRoutingTools);
        request.stem = "demo".to_string();
        (request, dir)
    }

    #[test]
    fn tau_escape_check_uses_the_footprint_side_and_connected_spans() {
        let dir = std::env::temp_dir().join(format!(
            "synth-tau-escape-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let board = dir.join("demo.kicad_pcb");
        std::fs::write(
            &board,
            crate::pcb_read::SAMPLE_BOARD.replace("\"R1\"", "\"J1\""),
        )
        .expect("write board");
        let mut request = RouteRequest::new(&board, &dir, RouterEngine::Tau);
        request.escapes.push(EscapeRequest {
            refdes: "J1".into(),
            method: Some("underpad".into()),
            layers: vec!["In1.Cu".into(), "In2.Cu".into()],
        });
        let diameter = 300_000;
        let drill = 100_000;
        request.tau_span_vias = Some(serde_json::from_value(serde_json::json!({
            "through": false,
            "types": [
                {"kind":"micro", "span":{"from":"F.Cu", "to":"In1.Cu", "diameter":diameter, "drill":drill}},
                {"kind":"micro", "span":{"from":"In2.Cu", "to":"B.Cu", "diameter":diameter, "drill":drill}}
            ]
        })).expect("schedule"));
        assert!(request.check_package_escapes(RouterEngine::Tau).is_err());
        assert!(
            request
                .check_package_escapes(RouterEngine::Fastroute)
                .is_err()
        );

        request.tau_span_vias.as_mut().unwrap().types.push(
            serde_json::from_value(serde_json::json!({
                "kind":"micro", "span":{"from":"In1.Cu", "to":"In2.Cu", "diameter":diameter, "drill":drill}
            }))
            .expect("connecting span"),
        );
        assert!(request.check_package_escapes(RouterEngine::Tau).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The ordinary path: both files land beside each other under the
    /// baseline name the router looks for.
    #[test]
    fn the_exported_project_is_preserved_beside_the_baseline() {
        let (request, dir) = exported("ok", true);
        request.preserve_baseline().expect("preserve");
        assert!(request.baseline_path().is_file(), "baseline board");
        assert!(
            request.baseline_project_path().is_file(),
            "the project the router reads has to be beside the board it reads"
        );
        assert!(
            request.baseline_rules_path().is_file(),
            "so do the custom design rules: the router reads `<stem>.synth.kicad_dru`"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A board exported without a project still routes. Absence is the
    /// optional part; it is a *failed copy* that is not.
    #[test]
    fn a_board_with_no_project_is_preserved_without_one() {
        let (request, dir) = exported("none", false);
        request.preserve_baseline().expect("preserve");
        assert!(request.baseline_path().is_file());
        assert!(!request.baseline_project_path().exists());
        assert!(!request.baseline_rules_path().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The case this guards. A project that exists and cannot be copied used
    /// to be discarded with `let _ =`, so the run continued, the router found
    /// no project beside the board, and it fell back to the engine's own
    /// defaults — the exact behaviour the copy exists to prevent, reported as
    /// success.
    ///
    /// The destination is made a directory, which `fs::copy` cannot write
    /// over on any platform.
    #[test]
    fn a_project_that_cannot_be_copied_fails_the_run() {
        let (request, dir) = exported("blocked", true);
        std::fs::create_dir_all(request.baseline_project_path()).expect("occupy the destination");
        let failure = request
            .preserve_baseline()
            .expect_err("a project that cannot be copied must not report success");
        let text = failure.to_string();
        assert!(
            text.contains("could not preserve the exported project"),
            "the failure must say which copy failed: {text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A board with nothing on it, for the policy questions that turn only
    /// on what it declares.
    fn empty_board() -> synth_ir::Board {
        synth_ir::Board {
            outline: None,
            name: "t".to_string(),
            layers: 4,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            schematic_paper: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            components: Vec::new(),
            nets: Vec::new(),
            diff_pairs: Vec::new(),
            notes: Vec::new(),
            legends: false,
            labels: true,
            keepouts: Vec::new(),
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: Vec::new(),
            buses: Vec::new(),
            modules: Vec::new(),
            groups: Vec::new(),
            variants: Vec::new(),
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        }
    }

    #[test]
    fn engine_round_trips_through_its_identifier() {
        for engine in RouterEngine::all() {
            assert_eq!(RouterEngine::parse(engine.as_str()), Some(engine));
        }
    }

    #[test]
    fn engine_parses_its_documented_aliases() {
        assert_eq!(
            RouterEngine::parse("KRT"),
            Some(RouterEngine::KiCadRoutingTools)
        );
        assert_eq!(
            RouterEngine::parse(" freerouting "),
            Some(RouterEngine::Freerouting)
        );
        assert_eq!(
            RouterEngine::parse("fast-route"),
            Some(RouterEngine::Fastroute)
        );
        assert_eq!(
            RouterEngine::parse("FASTROUTE"),
            Some(RouterEngine::Fastroute)
        );
    }

    #[test]
    fn every_engine_has_a_distinct_identifier_and_artifact_tag() {
        let mut identifiers = std::collections::BTreeSet::new();
        let mut tags = std::collections::BTreeSet::new();
        for engine in RouterEngine::all() {
            assert!(identifiers.insert(engine.as_str()));
            assert!(tags.insert(engine.artifact_tag()));
        }
        assert_eq!(RouterEngine::all().len(), 7);
        assert!(RouterEngine::all().contains(&RouterEngine::Tau));
        assert!(RouterEngine::portfolio().contains(&RouterEngine::Tau));
    }

    #[test]
    fn an_unknown_engine_name_is_rejected_rather_than_defaulted() {
        // Defaulting here would route with an engine the caller did not
        // ask for, which is exactly the silent substitution the contract
        // exists to prevent.
        assert_eq!(RouterEngine::parse("ngspice"), None);
        assert_eq!(RouterEngine::parse(""), None);
    }

    #[test]
    fn tau_is_the_default_engine() {
        assert_eq!(RouterEngine::default(), RouterEngine::Tau);
        // Discovery leads with the default, so the first entry an operator
        // sees is the engine an unconfigured run would use.
        assert_eq!(RouterEngine::all()[0], RouterEngine::default());
    }

    fn lowered(source: &str) -> synth_ir::Board {
        let parsed = synth_parser::parse(source, "recommend.synth");
        let ast = parsed.ast.expect("parses");
        synth_ir::lower(
            &ast,
            &synth_registry::Registry::default(),
            "recommend.synth",
        )
        .board
        .expect("lowers")
    }

    #[test]
    fn an_ordinary_design_recommends_the_default_engine() {
        let board =
            lowered("board \"b\" {\n  layers 2\n  component R1: resistor \"r_generic_0603\"\n}\n");
        let (engine, reason) = RouterEngine::recommended_given(&board, true);
        assert_eq!(engine, RouterEngine::Tau);
        assert!(!reason.is_empty());
        // A machine without Tau still routes, and says which engine did.
        let (engine, reason) = RouterEngine::recommended_given(&board, false);
        assert_eq!(engine, RouterEngine::Fastroute);
        assert!(reason.contains("Tau"), "{reason}");
    }

    #[test]
    fn only_an_escape_request_leaves_the_default_engine() {
        let design = |process: &str, escape: &str| {
            lowered(&format!(
                "board \"b\" {{\n  layers 4\n{process}  \
                 component R1: resistor \"r_generic_0603\" {escape}\n}}\n"
            ))
        };
        for (process, escape, requested) in [
            ("  requires via_in_pad\n", "", false),
            ("", "{ escape { off } }", false),
            ("", "{ escape { method underpad } }", true),
        ] {
            let board = design(process, escape);
            let (engine, reason) = RouterEngine::recommended_for_board(&board);
            let expected = if requested {
                RouterEngine::KiCadRoutingTools
            } else {
                RouterEngine::Fastroute
            };
            assert_eq!(engine, expected, "{process}{escape}");
            assert!(!engine.escape_request_ignored(&board), "{escape}");
            assert_eq!(
                RouterEngine::Fastroute.escape_request_ignored(&board),
                requested,
                "{escape}"
            );
            assert_eq!(
                reason.contains("kicad-routing-tools"),
                requested,
                "{reason}"
            );
        }
    }

    #[test]
    fn artifact_names_are_stem_prefixed_and_router_tagged() {
        let request = RouteRequest::new(
            Path::new("/tmp/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::KiCadRoutingTools,
        );
        assert_eq!(
            request.baseline_path(),
            Path::new("/tmp/out/demo.synth.kicad_pcb")
        );
        assert_eq!(
            request.candidate_path(),
            Path::new("/tmp/out/demo.kicadroutingtools.kicad_pcb")
        );
        assert_eq!(
            request.report_path(),
            Path::new("/tmp/out/demo.routing.json")
        );
    }

    #[test]
    fn the_router_never_reads_the_delivery_path() {
        // Routing in place is what makes a failure destructive. Every
        // adapter reads the baseline; this pins that the two paths are
        // genuinely distinct so the invariant is checkable.
        let request = RouteRequest::new(
            Path::new("/tmp/out/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::Freerouting,
        );
        assert_ne!(request.router_input_path(), request.board_path);
        assert_eq!(request.router_input_path(), request.baseline_path());
    }

    #[test]
    fn a_non_positive_override_is_ignored_rather_than_instantly_failing() {
        let limits = RouterLimits::default()
            .with_wall_clock(0)
            .with_passes(0)
            .with_threads(0);
        assert_eq!(limits, RouterLimits::default());

        let limits = RouterLimits::default()
            .with_wall_clock(30)
            .with_passes(2)
            .with_threads(8);
        assert_eq!(limits.wall_clock, Duration::from_secs(30));
        assert_eq!(limits.max_passes, 2);
        assert_eq!(limits.max_threads, 8);
    }

    #[test]
    fn engine_serialises_to_the_same_identifier_it_parses() {
        for engine in RouterEngine::all() {
            let json = serde_json::to_string(&engine).expect("serialise");
            assert_eq!(json, format!("\"{}\"", engine.as_str()));
            assert_eq!(
                serde_json::from_str::<RouterEngine>(&json).expect("deserialise"),
                engine
            );
        }
    }

    #[test]
    fn via_in_pad_requires_explicit_approval() {
        assert!(!FabricationPolicy::default().allow_via_in_pad);
    }

    /// A tier that sells the fill carries the capability, and still grants no
    /// permission: the design has not asked for one. Reading the capability as
    /// the permission would hand via-in-pad to every board exported against an
    /// advanced tier, including the ones that never needed it.
    #[test]
    fn a_capable_process_grants_no_permission_by_itself() {
        let policy = FabricationPolicy::from_profile_name("jlc-filled-via");

        assert!(policy.process_fills_via_in_pad);
        assert!(!policy.allow_via_in_pad);
    }

    #[test]
    fn a_standard_process_carries_no_capability() {
        let policy = FabricationPolicy::from_profile_name("jlcpcb");

        assert!(!policy.process_fills_via_in_pad);
        assert!(!policy.allow_via_in_pad);
    }

    /// The gate: a board's declaration grants a permission only where the
    /// process backs it.
    #[test]
    fn granting_via_in_pad_needs_the_process_to_offer_it() {
        let mut capable = FabricationPolicy::from_profile_name("jlc-filled-via");
        assert!(capable.grant_via_in_pad());
        assert!(capable.allow_via_in_pad);

        let mut incapable = FabricationPolicy::from_profile_name("jlcpcb");
        assert!(!incapable.grant_via_in_pad());
        assert!(
            !incapable.allow_via_in_pad,
            "a board must not approve its own fabrication"
        );
    }

    /// Switching profiles re-reads the capability from the tier being named,
    /// so a board cannot keep a process property it no longer declares.
    #[test]
    fn the_profile_floor_rebuilds_the_capability() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );

        // The filled/capped option is offered starting at four layers; a
        // two-layer declaration correctly resolves back to the standard tier.
        request.use_profile_floor("jlc-filled-via", 4);
        assert!(request.policy.process_fills_via_in_pad);

        request.use_profile_floor("jlcpcb", 4);
        assert!(!request.policy.process_fills_via_in_pad);
    }

    /// The router resolves the tier against the copper count as the exporter
    /// and DRC do. `jlc-advanced` is not sold on two layers, so a 2-layer
    /// board naming it is routed and gated against the standard floor, not
    /// against a fill nobody agreed to.
    #[test]
    fn the_profile_floor_is_resolved_against_the_layer_count() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );

        request.use_profile_floor("jlc-advanced", 4);
        assert_eq!(request.policy.min_drill_diameter_nm, 200_000);
        assert!(request.policy.process_fills_via_in_pad);

        request.use_profile_floor("jlc-advanced", 2);
        assert_eq!(request.policy.min_drill_diameter_nm, 200_000);
        assert!(!request.policy.process_fills_via_in_pad);
    }

    /// The router works to the limits the board is held to. A board that
    /// names no manufacturer and states its own is routed to those, looser
    /// than the default profile or stricter, and a manufacturer it names
    /// wins over them.
    #[test]
    fn the_board_floor_is_the_boards_own_limits_unless_it_names_a_manufacturer() {
        let own = "limits { min_trace_width 0.15mm min_via_diameter 0.4mm min_annular_ring 0.1mm min_edge_clearance 0.5mm min_hole_clearance 0.3mm }";
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::Tau,
        );

        let default = lowered("board \"b\" { layers 4 }");
        request.use_board_floor(&default);
        assert_eq!(request.policy.min_annular_ring_nm, 125_000);
        assert_eq!(request.profile_name, "jlc-standard");

        let board = lowered(&format!("board \"b\" {{ layers 4\n{own} }}"));
        request.use_board_floor(&board);
        assert_eq!(request.policy.min_annular_ring_nm, 100_000);
        assert_eq!(request.policy.min_drill_diameter_nm, 200_000);
        assert_eq!(request.policy.min_track_width_nm, 150_000);
        assert_eq!(request.policy.min_copper_to_edge_nm, 500_000);
        assert_eq!(request.profile_name, "design limits over jlc-standard");
        // What a name cannot carry reaches the engines through the profile.
        let profile = request.fabrication_profile(4);
        assert_eq!(profile.min_drill_to_copper_nm, 300_000);
        assert_eq!(profile.min_via_diameter_nm(), 400_000);
        assert_eq!(profile, synth_drc::ManufacturerProfile::for_board(&board));

        let named = lowered(&format!(
            "board \"b\" {{ layers 4\nmanufacturer \"pcbway\"\n{own} }}"
        ));
        request.use_board_floor(&named);
        assert_eq!(request.profile_name, "pcbway");
        assert_eq!(
            request.policy,
            FabricationPolicy::from_profile(&synth_drc::ManufacturerProfile::for_layers(
                "pcbway", 4
            ))
        );

        let defined = lowered(
            "board \"b\" { layers 4\nmanufacturer \"MyFab\" { min_drill 0.25mm }\nmanufacturer \"MyFab\" }",
        );
        request.use_board_floor(&defined);
        assert_eq!(request.policy.min_drill_diameter_nm, 250_000);
        assert_eq!(request.profile_name, "MyFab over jlc-standard");

        // Naming a profile by hand afterwards drops the board's.
        request.use_profile_floor("jlcpcb", 4);
        assert_eq!(
            request.fabrication_profile(4).min_drill_diameter_nm,
            200_000
        );
    }

    /// An override of copper under the board's own limit reaches the routing
    /// gate with the size it accepts down to; one the validator refuses does
    /// not reach it at all.
    #[test]
    fn a_limit_override_reaches_the_gate_only_as_the_validator_accepts_it() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::Tau,
        );
        let line = "override \"drill_out_of_range\" \"min_drill 0.2mm\" \"built with 0.2 mm vias\"";
        let own = lowered(&format!(
            "board \"b\" {{ layers 4\nlimits {{ min_drill 0.3mm }}\n{line} }}"
        ));
        request.use_board_overrides(&own);
        assert_eq!(
            request.overrides,
            [OverriddenFinding {
                code: "drill_out_of_range".into(),
                parts: vec!["min_drill".into(), "0.2mm".into()],
                at_least_nm: Some(200_000),
            }]
        );
        for refused in [
            format!(
                "board \"b\" {{ layers 4\nmanufacturer \"jlcpcb\"\nlimits {{ min_drill 0.3mm }}\n{line} }}"
            ),
            format!("board \"b\" {{ layers 4\n{line} }}"),
        ] {
            request.use_board_overrides(&lowered(&refused));
            assert!(request.overrides.is_empty(), "{refused}");
        }
    }

    /// The board's declaration reaches the router, which is what stops the
    /// gate from reporting via-in-pad as blocking on a board that asked for
    /// it and a process that sells it.
    #[test]
    fn a_declared_requirement_grants_the_permission_on_a_capable_tier() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        let mut board = empty_board();
        board
            .required_processes
            .insert(synth_ir::ProcessRequirement::ViaInPad);

        request.use_profile_floor("jlc-filled-via", 4);
        let unmet = request.use_board_process_requirements(&board);

        assert!(unmet.is_empty());
        assert!(request.policy.allow_via_in_pad);
    }

    #[test]
    fn a_declared_requirement_a_tier_refuses_is_reported_not_granted() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        let mut board = empty_board();
        board
            .required_processes
            .insert(synth_ir::ProcessRequirement::ViaInPad);

        request.use_profile_floor("jlcpcb", 2);
        let unmet = request.use_board_process_requirements(&board);

        assert_eq!(unmet, vec![synth_ir::ProcessRequirement::ViaInPad]);
        assert!(!request.policy.allow_via_in_pad);
    }

    /// The override is a promise about the panel, so a board declaration must
    /// not take it away. Assigning the capability here revoked it exactly when
    /// the tier cannot fill, which is the case `--krt-allow-via-in-pad` exists
    /// for: the run would then be refused for the one reason the operator had
    /// already answered.
    #[test]
    fn a_declaration_does_not_revoke_an_operator_override() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        let mut board = empty_board();
        board
            .required_processes
            .insert(synth_ir::ProcessRequirement::ViaInPad);

        // The operator's flag, applied before the floor as the CLI applies it.
        request.policy.allow_via_in_pad = true;
        request.use_profile_floor("jlcpcb", 2);
        let unmet = request.use_board_process_requirements(&board);

        assert!(
            request.policy.allow_via_in_pad,
            "the override must survive a board declaring the same process"
        );
        assert_eq!(
            unmet,
            vec![synth_ir::ProcessRequirement::ViaInPad],
            "and the tier still does not offer it, which is what gets reported"
        );
    }

    /// An operator override is a promise about the panel rather than a claim
    /// about the tier, so it survives a profile swap. The capability does not,
    /// which is what keeps the two facts distinguishable afterwards.
    #[test]
    fn an_operator_override_survives_the_profile_floor() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );

        request.policy.allow_via_in_pad = true;
        request.use_profile_floor("jlcpcb", 2);

        assert!(request.policy.allow_via_in_pad);
        assert!(!request.policy.process_fills_via_in_pad);
    }

    /// A board that declares a `diff_pair` with a budget hands the verdict a
    /// request carrying the pair by net name, budget included, so the
    /// delivered copper can be measured against it (absmach/synth#447).
    #[test]
    fn a_declared_diff_pair_reaches_the_verdict_request() {
        let mut board = empty_board();
        board.nets = vec![
            synth_ir::Net {
                id: synth_ir::NetId(0),
                name: "USB_DP".to_string(),
                auto_named: false,
                endpoints: vec![synth_ir::NetEndpoint {
                    component: synth_ir::ComponentId(1),
                    pin: synth_ir::PinId(0),
                    source_span: synth_diagnostics::Span::new(0, 0),
                }],
                netclass: None,
                voltage: None,
            },
            synth_ir::Net {
                id: synth_ir::NetId(1),
                name: "USB_DN".to_string(),
                auto_named: false,
                endpoints: vec![synth_ir::NetEndpoint {
                    component: synth_ir::ComponentId(1),
                    pin: synth_ir::PinId(1),
                    source_span: synth_diagnostics::Span::new(0, 0),
                }],
                netclass: None,
                voltage: None,
            },
        ];
        board.diff_pairs = vec![synth_ir::DiffPair {
            positive: "U1_usb_dp".to_string(),
            negative: "U1_usb_dn".to_string(),
            positive_net: Some(synth_ir::NetId(0)),
            negative_net: Some(synth_ir::NetId(1)),
            impedance: None,
            max_skew: Some(synth_ir::Length(150_000)),
            couple: None,
            source_span: synth_diagnostics::Span::new(0, 0),
        }];

        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.use_board_diff_pairs(&board);

        assert_eq!(request.diff_pairs.len(), 1, "{:?}", request.diff_pairs);
        let pair = &request.diff_pairs[0];
        assert_eq!(pair.positive, "USB_DP");
        assert_eq!(pair.negative, "USB_DN");
        assert_eq!(pair.max_skew_nm, Some(150_000));
        assert!(pair.declares_skew());
    }

    /// A board with no `diff_pair` leaves the request without any, and a
    /// pair without a budget is carried without enforcing one.
    #[test]
    fn a_board_with_no_declared_pair_enforces_no_skew() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.use_board_diff_pairs(&empty_board());
        assert!(request.diff_pairs.is_empty());
        assert!(
            !DiffPairRequest {
                positive: "A".to_string(),
                negative: "B".to_string(),
                max_skew_nm: None,
            }
            .declares_skew()
        );
    }
}
