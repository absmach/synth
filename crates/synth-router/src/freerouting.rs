// SPDX-License-Identifier: Apache-2.0

//! The FreeRouting adapter.
//!
//! FreeRouting is the managed alternative to KiCadRoutingTools: the JAR and,
//! where present, the Java runtime are managed by the project, and the board
//! is routed through a Specctra round trip.
//!
//! Three details carry most of the weight:
//!
//! - **The router reads the baseline, not the delivery path.** Routing
//!   in place would make a failed run destructive.
//! - **`--clean-netlist` is on by default.** Routing a board that already
//!   carries Synth copper lets that copper survive the round trip and be
//!   mistaken for a route the engine produced. Routing from a freshly
//!   written netlist is what makes the result attributable.
//! - **Exit code zero is not success.** The engine exits `0` after routing
//!   nothing at all, so the candidate is checked for actually existing
//!   before it is handed to validation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::capability::{BUNDLED_JRE_DIR, PINNED_FREEROUTING_JAR, which};
use crate::contract::{FreeroutingOptions, RouteRequest, RouterEngine};
use crate::failure::{RouterFailure, RouterFailureReason, RouterStage};
use crate::result::{RouteArtifacts, RouteStatistics, RouterProvenance};
use crate::tools::ToolPaths;

/// The helper script that drives the JAR, the Specctra export, and the
/// SES import.
pub const HELPER: &str = "freeroute_autoroute.py";

/// What an adapter hands back for validation.
///
/// A candidate is "the board the engine wrote", not "a good board". Every
/// field here is either a path or something the engine claimed; the
/// verdicts are reached later, from the file itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    /// Where the engine wrote its board.
    pub candidate_path: PathBuf,
    /// Paths of everything retained, already filtered to what exists.
    pub artifacts: RouteArtifacts,
    pub provenance: RouterProvenance,
    pub statistics: RouteStatistics,
}

impl Candidate {
    /// Replace the delivered board with this candidate.
    ///
    /// A rename, so the baseline is untouched either way: validation runs
    /// before this is called, and a validated candidate is the only thing
    /// that ever reaches it.
    pub fn install(&self, delivered: &Path) -> Result<(), String> {
        std::fs::rename(&self.candidate_path, delivered).map_err(|e| {
            format!(
                "could not install {} as {}: {e}",
                self.candidate_path.display(),
                delivered.display()
            )
        })
    }
}

/// FreeRouting's JSON summary, as written by the helper.
///
/// Every field is optional because the helper is a thin wrapper and
/// different FreeRouting releases emit different logs. The report is
/// provenance: validation reads the board, not this.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FreeroutingReport {
    #[serde(default)]
    pub router: String,
    #[serde(default)]
    pub jar: Option<String>,
    #[serde(default)]
    pub java_version: Option<String>,
    #[serde(default)]
    pub passes: Option<u32>,
    #[serde(default)]
    pub threads: Option<u32>,
    #[serde(default)]
    pub ses_path: Option<String>,
    #[serde(default)]
    pub imported_segments: Option<usize>,
    #[serde(default)]
    pub imported_vias: Option<usize>,
    #[serde(default)]
    pub notes: Vec<String>,
}

/// Build the command line for a FreeRouting run.
///
/// Pure so the argv can be asserted in a test without a JVM: this is the
/// boundary where a wrong flag silently changes routing behaviour, and it
/// is the cheapest place to pin it.
fn command_tail(request: &RouteRequest) -> Vec<String> {
    let mut args = vec![
        // Bounded on both axes. An unbounded pass count is how a router
        // run turns into an unbounded CI job.
        "--passes".to_string(),
        request.limits.max_passes.to_string(),
        "--threads".to_string(),
        request.limits.max_threads.to_string(),
        // When this run is killed. The helper may route a second time, and
        // must not lose a finished result by doing so.
        "--time-limit-s".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
        "--ses-output".to_string(),
        request.ses_path().display().to_string(),
        "--report".to_string(),
        request.router_report_path().display().to_string(),
    ];
    if request.freerouting.clean_netlist {
        args.push("--clean-netlist".to_string());
    }
    if !request.freerouting.retain_session {
        args.push("--no-retain-session".to_string());
    }
    if request.policy.allow_via_in_pad {
        args.push("--allow-via-in-pad".to_string());
        // An operator's override on a process that leaves the via open keeps
        // the helper's cautious rule (big pads only). A process that fills
        // and caps it lets any pad wide enough hold its own via.
        if request.policy.process_fills_via_in_pad {
            args.push("--filled-via-in-pad".to_string());
        }
    }
    // A pinned net reaches the engine as `(use_layer …)` on its DSN class,
    // which FreeRouting and FastRoute both obey. The helper writes it; the
    // routed copper is still checked against the same pin afterwards
    // (`E-SYNTH-DRC-023`), so an engine that ignored it would be caught.
    for pin in &request.net_layers {
        args.extend([
            "--net-layers".to_string(),
            format!("{}={}", pin.net, pin.layers.join(",")),
        ]);
    }
    args
}

#[must_use]
pub fn build_command(
    request: &RouteRequest,
    helper: &Path,
    jar: &Path,
    java: &Path,
) -> Vec<String> {
    let mut args = vec![
        helper.display().to_string(),
        request.router_input_path().display().to_string(),
        request.candidate_path().display().to_string(),
        "--jar".to_string(),
        jar.display().to_string(),
        "--java".to_string(),
        java.display().to_string(),
    ];
    // The board-edge floor reaches the engine only here. KiCad carries it as a
    // custom `.kicad_dru` rule, which Specctra DSN export drops, so without
    // this the engine routes up to the outline and the independent gate
    // rejects copper the engine had no way to know was too close.
    // FreeRouting 2.5.0+ honours it; older releases accept and ignore it, so it
    // needs no version gate. FastRoute takes the same setting (see
    // `build_command_fastroute`).
    args.extend([
        "--copper-to-edge-clearance-um".to_string(),
        nm_to_um_ceil(request.policy.min_copper_to_edge_nm).to_string(),
    ]);
    args.extend(command_tail(request));
    args
}

/// Nanometres to whole micrometres, rounding **up**.
///
/// The value is a floor, so rounding down would hand the engine a clearance
/// slacker than the process allows and reintroduce the violation this is here
/// to prevent.
const fn nm_to_um_ceil(nm: i64) -> i64 {
    if nm <= 0 { 0 } else { (nm + 999) / 1000 }
}

/// The same Specctra round trip, driven by a FastRoute binary instead of a
/// JAR and JVM. FastRoute accepts `-mp`/`-mt`, so all of the shared limits
/// travel unchanged; only FastRoute's own algorithm switches are added.
#[must_use]
pub fn build_command_fastroute(
    request: &RouteRequest,
    helper: &Path,
    binary: &Path,
) -> Vec<String> {
    let mut args = vec![
        helper.display().to_string(),
        request.router_input_path().display().to_string(),
        request.candidate_path().display().to_string(),
        "--binary".to_string(),
        binary.display().to_string(),
        // FastRoute honours `router.copper_to_edge_clearance_um`: asked for
        // 1 mm on the multirail qualification board, its copper kept 1.1 mm
        // from the outline, against 0.33 mm unset. Without it the edge rule
        // the DSN drops is broken by a few micrometres.
        "--copper-to-edge-clearance-um".to_string(),
        nm_to_um_ceil(request.policy.min_copper_to_edge_nm).to_string(),
    ];
    args.extend(command_tail(request));
    let options = &request.fastroute;
    if options.parity {
        args.push("--fastroute-parity".to_string());
    }
    if !options.enhancements {
        args.push("--fastroute-no-enhancements".to_string());
    }
    if let Some(starts) = options.multi_start {
        args.extend(["--fastroute-multi-start".to_string(), starts.to_string()]);
    }
    args
}

/// The same Specctra round trip, driven by an Oxitrace binary.
///
/// Oxitrace accepts FreeRouting's own `-de`/`-do`/`-mp`/`-mt` flags (its CLI
/// translates them), so the helper's `--binary` mode drives it unchanged; no
/// FastRoute switch ever reaches it. The board-edge floor does travel: the
/// helper forwards it as Oxitrace's `copper_to_edge_clearance_um` setting
/// rather than leaving the engine's 250 µm default under a stricter floor.
#[must_use]
pub fn build_command_oxitrace(request: &RouteRequest, helper: &Path, binary: &Path) -> Vec<String> {
    let mut args = vec![
        helper.display().to_string(),
        request.router_input_path().display().to_string(),
        request.candidate_path().display().to_string(),
        "--binary".to_string(),
        binary.display().to_string(),
        "--engine-name".to_string(),
        "oxitrace".to_string(),
        "--copper-to-edge-clearance-um".to_string(),
        nm_to_um_ceil(request.policy.min_copper_to_edge_nm).to_string(),
    ];
    args.extend(command_tail(request));
    if request.oxitrace.deterministic {
        args.push("--deterministic".to_string());
    }
    args
}

/// Run FreeRouting over the request's baseline.
///
/// Returns a [`Candidate`] when the engine produced a board, and a
/// structured [`RouterFailure`] when it did not — including when it
/// exited `0` and wrote nothing, which is FreeRouting's signature
/// failure mode.
#[allow(clippy::too_many_lines)]
pub fn route(request: &RouteRequest) -> Result<Candidate, RouterFailure> {
    route_engine(request, RouterEngine::Freerouting)
}

/// Run either engine that speaks the Specctra DSN→SES contract.
///
/// Both share the export, clean-netlist, import and validation path; only
/// the way the engine is launched differs. Keeping one implementation means
/// a fix to the round trip cannot land for FreeRouting and silently miss
/// FastRoute.
pub fn route_engine(
    request: &RouteRequest,
    engine: RouterEngine,
) -> Result<Candidate, RouterFailure> {
    request.check_package_escapes(engine)?;
    let prerequisites = Prerequisite::resolve(request, engine)?;
    run_with(request, &prerequisites)
}

/// Everything needed to invoke the engine, resolved up front.
///
/// Resolving first means a missing JAR, runtime, or checkout is reported
/// as a capability error before any work starts, rather than as a spawn
/// failure from inside the adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
enum EngineInvocation {
    Jar { jar: PathBuf, java: PathBuf },
    Binary { binary: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Prerequisite {
    engine: RouterEngine,
    python: PathBuf,
    helper: PathBuf,
    invocation: EngineInvocation,
}

impl Prerequisite {
    fn resolve(request: &RouteRequest, engine: RouterEngine) -> Result<Self, RouterFailure> {
        let tools = &request.tools;
        let invocation = if engine == RouterEngine::Fastroute || engine == RouterEngine::Oxitrace {
            let (binary, missing) = if engine == RouterEngine::Fastroute {
                (
                    crate::capability::resolve_fastroute(tools),
                    "no FastRoute binary found; set SYNTH_FASTROUTE_BIN or pass \
                     --fastroute-binary",
                )
            } else {
                (
                    crate::capability::resolve_oxitrace(tools),
                    "no Oxitrace binary found; set SYNTH_OXITRACE_BIN or pass \
                     --oxitrace-binary",
                )
            };
            let binary = binary.ok_or_else(|| {
                RouterFailure::for_stage(
                    engine,
                    RouterStage::Capability,
                    RouterFailureReason::NotInstalled,
                    missing,
                )
            })?;
            EngineInvocation::Binary { binary }
        } else {
            let jar = resolve_jar(tools).ok_or_else(|| {
                RouterFailure::for_stage(
                    engine,
                    RouterStage::Capability,
                    RouterFailureReason::JarMissing,
                    format!(
                        "no FreeRouting JAR found; looked for {PINNED_FREEROUTING_JAR} under \
                         freerouting/ in SYNTH_TOOLS_DIR, the checkout's tools/ and \
                         ~/.local/share/synth. Set SYNTH_FREEROUTING_JAR or pass --freerouting-jar."
                    ),
                )
            })?;
            let java = resolve_java(tools).ok_or_else(|| {
                RouterFailure::for_stage(
                    engine,
                    RouterStage::Capability,
                    RouterFailureReason::JavaMissing,
                    format!(
                        "no Java runtime found; looked at {BUNDLED_JRE_DIR}/bin/java and `java`"
                    ),
                )
            })?;
            EngineInvocation::Jar { jar, java }
        };
        let python = resolve_helper_python(tools).ok_or_else(|| {
            RouterFailure::for_stage(
                engine,
                RouterStage::Capability,
                RouterFailureReason::NotInstalled,
                "no `python3` on PATH can import KiCad's `pcbnew` bindings, which \
                 tools/freeroute_autoroute.py requires; use KiCad's own interpreter or \
                 point SYNTH_FREEROUTING_PYTHON at one",
            )
        })?;
        let helper = crate::repo_tool(tools, HELPER).ok_or_else(|| {
            RouterFailure::for_stage(
                engine,
                RouterStage::Capability,
                RouterFailureReason::NotInstalled,
                format!("{HELPER} was not found in {}", crate::TOOL_SEARCH),
            )
        })?;

        Ok(Self {
            engine,
            python,
            helper,
            invocation,
        })
    }
}

/// Invoke the helper and classify the outcome.
#[allow(clippy::too_many_lines)]
fn run_with(
    request: &RouteRequest,
    prerequisites: &Prerequisite,
) -> Result<Candidate, RouterFailure> {
    let Prerequisite {
        engine,
        python,
        helper,
        invocation: engine_invocation,
    } = prerequisites.clone();

    // The duplicate-run guard is held by `crate::route`, the single
    // supported entry point. Taking it again here would refuse every run.
    let _ = std::fs::remove_file(request.candidate_path());
    if let Some(parent) = request.candidate_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let argv = match &engine_invocation {
        EngineInvocation::Jar { jar, java } => build_command(request, &helper, jar, java),
        EngineInvocation::Binary { binary } => {
            if engine == RouterEngine::Oxitrace {
                build_command_oxitrace(request, &helper, binary)
            } else {
                build_command_fastroute(request, &helper, binary)
            }
        }
    };
    let start = std::time::Instant::now();
    // The helper starts the engine as a child of its own, which must not
    // outlive it on a timeout or when synth is stopped.
    let invocation = crate::process::run_in_process_group(
        &python,
        &argv,
        request.limits.wall_clock,
        request.limits.max_output_bytes,
    )
    .map_err(|error| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            if error.not_found {
                RouterFailureReason::NotInstalled
            } else {
                RouterFailureReason::SpawnFailed
            },
            error.detail,
        )
    })?;
    let duration_ms = start.elapsed().as_millis() as u64;

    // Retain whatever the engine said, success or failure: the log is what
    // makes a failed run diagnosable without re-running it.
    let log_path = request.session_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&log_path, invocation.combined_output());

    let report = read_report(&request.router_report_path());
    let mut settings = BTreeMap::new();
    settings.insert("passes".to_string(), request.limits.max_passes.to_string());
    settings.insert(
        "threads".to_string(),
        request.limits.max_threads.to_string(),
    );
    settings.insert(
        "clean_netlist".to_string(),
        request.freerouting.clean_netlist.to_string(),
    );
    settings.insert(
        "wall_clock_secs".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
    );
    if invocation.output_truncated {
        settings.insert("output_truncated".to_string(), "true".to_string());
    }

    if engine == RouterEngine::Fastroute {
        settings.insert(
            "copper_to_edge_clearance_um".to_string(),
            nm_to_um_ceil(request.policy.min_copper_to_edge_nm).to_string(),
        );
        settings.insert("parity".to_string(), request.fastroute.parity.to_string());
        settings.insert(
            "enhancements".to_string(),
            request.fastroute.enhancements.to_string(),
        );
        if let Some(starts) = request.fastroute.multi_start {
            settings.insert("multi_start".to_string(), starts.to_string());
        }
    }
    if engine == RouterEngine::Oxitrace {
        settings.insert(
            "deterministic".to_string(),
            request.oxitrace.deterministic.to_string(),
        );
        settings.insert(
            "copper_to_edge_clearance_um".to_string(),
            nm_to_um_ceil(request.policy.min_copper_to_edge_nm).to_string(),
        );
    }

    let (engine_version, runtime_version) = match &engine_invocation {
        EngineInvocation::Jar { jar, java } => (
            report
                .as_ref()
                .and_then(|r| r.jar.clone())
                .or_else(|| jar.file_name().map(|n| n.to_string_lossy().into_owned())),
            report
                .as_ref()
                .and_then(|r| r.java_version.clone())
                .or_else(|| crate::capability::probe_runtime_version(java)),
        ),
        EngineInvocation::Binary { binary } => (
            crate::capability::probe_version(binary, &["--version"]),
            None,
        ),
    };

    let provenance = RouterProvenance {
        engine: engine.as_str().to_string(),
        engine_version,
        runtime_version,
        profile: request.profile_name.clone(),
        command: invocation.command.clone(),
        settings,
        input_hash: request.input_hash.clone(),
        output_hash: String::new(),
        source_revision: request.source_revision.clone(),
        duration_ms,
    };

    check_process_outcome(engine, HELPER, &invocation, request)?;

    // Exit code zero with no board is the characteristic failure of both
    // Specctra engines: they complete cleanly after routing nothing.
    if !request.candidate_path().is_file() {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Import,
            RouterFailureReason::NoOutput,
            format!(
                "{engine} exited successfully but wrote no board at {}; the baseline \
                 export is preserved unchanged",
                request.candidate_path().display()
            ),
        )
        .with_exit_code(Some(0)));
    }

    let board = std::fs::read_to_string(request.candidate_path())
        .ok()
        .and_then(|text| crate::pcb_read::PcbBoard::parse(&text).ok());

    Ok(Candidate {
        candidate_path: request.candidate_path(),
        artifacts: RouteArtifacts {
            baseline: request.baseline_path(),
            candidate: Some(request.candidate_path()),
            delivered: Some(request.board_path.clone()),
            session_log: Some(log_path),
            ses: Some(request.ses_path()),
            router_report: Some(request.router_report_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance,
        statistics: statistics_from(board.as_ref(), report.as_ref()),
    })
}

/// The first non-empty line of a process's output, for a one-line
/// diagnostic that still quotes the engine rather than paraphrasing it.
#[must_use]
pub fn first_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("no output")
        .to_string()
}

/// Turn a bounded invocation into a failure, or `Ok(())` when the process
/// ran to completion.
///
/// Shared by both adapters because the three ways a run can stop early —
/// budget exhausted, cancelled, crashed — mean the same thing whichever
/// engine was running, and reporting them differently would let a reader
/// infer that one engine is better behaved than the other.
///
/// # Errors
/// Returns a [`RouterFailure`] whose stage and reason identify why the
/// process did not finish.
pub fn check_process_outcome(
    engine: RouterEngine,
    helper: &str,
    invocation: &crate::process::Invocation,
    request: &RouteRequest,
) -> Result<(), RouterFailure> {
    if invocation.timed_out {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Timeout,
            format!(
                "{engine} did not finish within {}s and was terminated; the baseline \
                 export at {} is preserved",
                request.limits.wall_clock.as_secs(),
                request.baseline_path().display()
            ),
        ));
    }
    if invocation.cancelled {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Cancelled,
            format!("the {engine} run was cancelled before it finished"),
        ));
    }
    if invocation.exit_code != Some(0) {
        // A missing `pcbnew` is a configuration problem, not a crash: the
        // interpreter ran and the helper started. Naming it separately turns
        // a wall of Python traceback into an answer, because the interpreter
        // that ships with KiCad is rarely the `python3` first on PATH.
        let output = invocation.combined_output();
        if output.contains("No module named 'pcbnew'")
            || output.contains("No module named \"pcbnew\"")
        {
            return Err(RouterFailure::for_stage(
                engine,
                RouterStage::Route,
                RouterFailureReason::PythonBindingsMissing,
                "tools/freeroute_autoroute.py needs KiCad's `pcbnew` module, which the \
                 interpreter on PATH does not have; set SYNTH_FREEROUTING_PYTHON to \
                 KiCad's own Python"
                    .to_string(),
            )
            .with_exit_code(invocation.exit_code));
        }
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Crashed,
            format!(
                "tools/{helper} {}: {}",
                invocation
                    .exit_code
                    .map_or_else(|| "was terminated".to_string(), |c| format!("exited {c}")),
                first_line(&output)
            ),
        )
        .with_exit_code(invocation.exit_code));
    }
    Ok(())
}

/// Candidate JAR locations, most specific first.
///
/// An explicit configuration always wins; the pinned JAR name is searched
/// before any looser match so a stray newer JAR in the directory cannot
/// silently change which engine version runs.
#[must_use]
pub fn resolve_jar(tools: &ToolPaths) -> Option<PathBuf> {
    if let Some(configured) = &tools.freerouting_jar {
        return configured.is_file().then(|| configured.clone());
    }
    for base in tool_roots(tools) {
        let jar = base.join("freerouting").join(PINNED_FREEROUTING_JAR);
        if jar.is_file() {
            return Some(jar);
        }
    }
    None
}

/// The Java runtime that runs FreeRouting: the configured one, else the
/// bundled JRE, else `java` on `PATH`.
#[must_use]
pub fn resolve_java(tools: &ToolPaths) -> Option<PathBuf> {
    if let Some(configured) = &tools.freerouting_java {
        return configured.is_file().then(|| configured.clone());
    }
    for base in tool_roots(tools) {
        let bundled = base.join("jre25").join("bin").join("java");
        if bundled.is_file() {
            return Some(bundled);
        }
    }
    which("java")
}

/// Directories that may hold Synth's helper scripts, `freerouting/` and the
/// bundled JRE, in the order they are searched: `SYNTH_TOOLS_DIR`, then the
/// checkout's `tools/`, then the setup script's install directory
/// (`$XDG_DATA_HOME/synth`, else `~/.local/share/synth`). The last one is what
/// a copied binary, run outside any checkout, has to go on.
#[must_use]
pub fn tool_roots(tools: &ToolPaths) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |dir: PathBuf| {
        if !roots.contains(&dir) {
            roots.push(dir);
        }
    };
    if let Some(configured) = &tools.tools_dir {
        push(configured.clone());
    }
    for root in crate::repo_roots() {
        push(root.join("tools"));
        if let Some(parent) = root.parent() {
            push(parent.join("tools"));
        }
    }
    if let Some(data_dir) = &tools.data_dir {
        roots.push(data_dir.join("synth"));
    }
    roots
}

/// Whether an interpreter can actually import KiCad's board bindings.
///
/// `pcbnew` ships with KiCad's own Python and is often absent from the
/// `python3` first on PATH — so an interpreter that merely exists is not an
/// interpreter that can run the helper. Probing here turns a failure that
/// would otherwise surface as a crashed route, after the board has already
/// been exported, into a capability answer that says what to install.
/// The interpreter that runs the FreeRouting helper.
///
/// The configured interpreter wins outright. Otherwise a well-known system
/// interpreter that actually imports `pcbnew` is preferred over whatever
/// `python3` happens to be first on `PATH` (often a version-manager shim
/// that cannot see KiCad's bindings, while a versioned
/// `/usr/bin/python3.<minor>` can). The `PATH` fallback is unprobed: the
/// helper is invoked *through* this interpreter — `python3
/// tools/freeroute_autoroute.py …` — so an interpreter that only stands in
/// for one (as the tests install) remains a valid final answer, and
/// whether it can import `pcbnew` is answered at the route stage, where a
/// failure names the module and the fix.
///
/// [`ToolPaths::freerouting_python`] (`SYNTH_FREEROUTING_PYTHON`) overrides
/// the search outright.
#[must_use]
pub fn resolve_helper_python(tools: &ToolPaths) -> Option<PathBuf> {
    if let Some(configured) = &tools.freerouting_python {
        return Some(configured.clone());
    }
    for candidate in crate::capability::pcbnew_python_candidates() {
        if candidate.is_file() && crate::capability::imports_pcbnew(&candidate) {
            return Some(candidate);
        }
    }
    which("python3").or_else(|| which("python"))
}

fn read_report(path: &Path) -> Option<FreeroutingReport> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Statistics for the candidate.
///
/// Copper counts come from the board that was actually written, not from
/// the engine's log, so the two can be compared. The engine's own claims
/// are preserved under `engine_findings` rather than being trusted.
#[must_use]
pub fn statistics_from(
    board: Option<&crate::pcb_read::PcbBoard>,
    report: Option<&FreeroutingReport>,
) -> RouteStatistics {
    let mut statistics = RouteStatistics::default();
    let mut findings = BTreeMap::new();
    if let Some(report) = report {
        findings.insert(
            "claimed_imported_segments".to_string(),
            report
                .imported_segments
                .map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        );
        findings.insert(
            "claimed_imported_vias".to_string(),
            report
                .imported_vias
                .map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        );
        for note in &report.notes {
            findings.insert(format!("note.{note}"), String::new());
        }
    }
    if let Some(board) = board {
        statistics.segments = board.segments.len();
        statistics.vias = board.vias.len();
        statistics.wire_length_mm = board.wire_length_mm();
    }
    statistics.engine_findings = findings;
    statistics
}

/// Default options, re-exported so callers do not have to name the module.
#[must_use]
pub fn default_options() -> FreeroutingOptions {
    FreeroutingOptions::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{RouterEngine, RouterLimits};

    fn request() -> RouteRequest {
        let mut request = RouteRequest::new(
            Path::new("/tmp/out/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::Freerouting,
        );
        request.stem = "demo".to_string();
        request.limits = RouterLimits::default();
        request
    }

    fn argv(request: &RouteRequest) -> String {
        build_command(
            request,
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("/repo/tools/freerouting/freerouting-2.6.0.jar"),
            Path::new("/opt/java/bin/java"),
        )
        .join(" ")
    }

    #[test]
    fn explicit_escapes_require_a_capable_engine_even_when_selected_manually() {
        for engine in [
            RouterEngine::Fastroute,
            RouterEngine::Freerouting,
            RouterEngine::Oxitrace,
            RouterEngine::Trouting,
            RouterEngine::PcbRouter,
        ] {
            for (method, layers) in [(Some("channel"), vec![]), (None, vec!["In2.Cu"])] {
                let mut req = request();
                req.engine = engine;
                req.tools.fastroute_bin = Some(PathBuf::from("/nonexistent/absent-fastroute"));
                req.escapes.push(crate::contract::EscapeRequest {
                    refdes: "J1".into(),
                    method: method.map(str::to_owned),
                    layers: layers.into_iter().map(str::to_owned).collect(),
                });
                let failure = match engine {
                    RouterEngine::Trouting => crate::trouting::route(&req),
                    RouterEngine::PcbRouter => crate::pcb_router::route(&req),
                    _ => route_engine(&req, engine),
                }
                .expect_err("cannot encode package exits");
                assert_eq!(failure.stage, RouterStage::Capability);
                assert!(
                    req.check_package_escapes(RouterEngine::KiCadRoutingTools)
                        .is_ok()
                );
                req.escapes_off.push("J1".into());
                assert!(req.check_package_escapes(engine).is_ok());
                assert_eq!(failure.reason, RouterFailureReason::Unsupported);
                assert_eq!(failure.engine, engine);
                assert!(failure.detail.contains("J1"));
                assert!(failure.remediation.contains("kicad-routing-tools"));
            }
        }
    }

    #[test]
    fn no_explicit_package_constraints_leave_engine_discovery_alone() {
        let mut req = request();
        req.engine = RouterEngine::Fastroute;
        req.tools.fastroute_bin = Some(PathBuf::from("/nonexistent/absent-fastroute"));
        req.escapes.push(crate::contract::EscapeRequest {
            refdes: "J1".into(),
            method: None,
            layers: Vec::new(),
        });
        let failure = route_engine(&req, req.engine).expect_err("absent engine");
        assert_eq!(failure.reason, RouterFailureReason::NotInstalled);
    }

    #[test]
    fn fastroute_uses_the_binary_without_leaking_jar_or_java_flags() {
        let mut request = request();
        request.fastroute.parity = true;
        request.fastroute.enhancements = false;
        request.fastroute.multi_start = Some(4);
        let args = build_command_fastroute(
            &request,
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("/opt/fastroute"),
        );
        let joined = args.join(" ");
        assert!(joined.contains("--binary /opt/fastroute"), "{joined}");
        assert!(joined.contains("--fastroute-parity"), "{joined}");
        assert!(joined.contains("--fastroute-no-enhancements"), "{joined}");
        assert!(joined.contains("--fastroute-multi-start 4"), "{joined}");
        assert!(!joined.contains("--jar"), "{joined}");
        assert!(!joined.contains("--java"), "{joined}");
        assert!(
            joined.contains("--passes 40"),
            "the shared limits still travel"
        );
    }

    #[test]
    fn the_helper_is_told_when_its_run_is_killed() {
        let mut request = request();
        request.limits = RouterLimits::default().with_wall_clock(300);
        assert!(
            argv(&request).contains("--time-limit-s 300"),
            "{}",
            argv(&request)
        );
    }

    #[test]
    fn oxitrace_uses_the_binary_without_leaking_fastroute_flags() {
        let mut request = request();
        request.oxitrace.deterministic = true;
        // FastRoute knobs set on the same request must not reach Oxitrace:
        // a flag an engine silently ignores reads as a setting applied.
        request.fastroute.parity = true;
        request.fastroute.enhancements = false;
        request.fastroute.multi_start = Some(4);
        let args = build_command_oxitrace(
            &request,
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("/opt/oxt"),
        );
        let joined = args.join(" ");
        assert!(joined.contains("--binary /opt/oxt"), "{joined}");
        assert!(joined.contains("--engine-name oxitrace"), "{joined}");
        assert!(joined.contains("--deterministic"), "{joined}");
        assert!(
            joined.contains("--copper-to-edge-clearance-um 300"),
            "the board-edge floor reaches Oxitrace: {joined}"
        );
        assert!(!joined.contains("--fastroute"), "{joined}");
        assert!(!joined.contains("--parity"), "{joined}");
        assert!(!joined.contains("--jar"), "{joined}");
    }

    #[test]
    fn fastroute_carries_no_oxitrace_flags() {
        let mut request = request();
        request.oxitrace.deterministic = true;
        let joined = build_command_fastroute(
            &request,
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("/opt/fastroute"),
        )
        .join(" ");
        assert!(!joined.contains("--engine-name"), "{joined}");
        assert!(!joined.contains("--deterministic"), "{joined}");
    }

    #[test]
    fn the_jar_command_carries_no_fastroute_flags() {
        let mut request = request();
        request.fastroute.parity = true;
        request.fastroute.multi_start = Some(4);
        let joined = argv(&request);
        assert!(joined.contains("--jar"), "{joined}");
        assert!(!joined.contains("--binary"), "{joined}");
        assert!(!joined.contains("--fastroute"), "{joined}");
    }

    #[test]
    fn the_board_edge_floor_reaches_freerouting_and_fastroute() {
        let fast = build_command_fastroute(
            &request(),
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("/opt/fastroute"),
        )
        .join(" ");
        assert!(fast.contains("--copper-to-edge-clearance-um 300"), "{fast}");

        // The DSN export drops KiCad's custom edge rule, so the engine has to
        // be told the floor explicitly. Round UP: a 150.5 um floor must not
        // become a slacker 150 um.
        let mut request = request();
        assert!(
            argv(&request).contains("--copper-to-edge-clearance-um 300"),
            "{}",
            argv(&request)
        );
        request.policy.min_copper_to_edge_nm = 150_500;
        assert!(
            argv(&request).contains("--copper-to-edge-clearance-um 151"),
            "{}",
            argv(&request)
        );
    }

    fn invocation(stderr: &str, exit_code: Option<i32>) -> crate::process::Invocation {
        crate::process::Invocation {
            command: Vec::new(),
            stdout: String::new(),
            stderr: stderr.to_string(),
            exit_code,
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            cwd: PathBuf::from("/tmp"),
        }
    }

    /// A layer-pinned net reaches every Specctra engine, so the board is
    /// routed with the pin instead of refused. Measured on the multirail
    /// qualification board: with `(use_layer F.Cu)` on its class, XTAL came
    /// back on F.Cu alone from both FreeRouting 2.6.0 and FastRoute 0.1.16.
    #[test]
    fn a_layer_pin_reaches_every_specctra_engine() {
        let mut request = request();
        request.net_layers = vec![crate::contract::NetLayers {
            net: "ETH_TXP".to_string(),
            layers: vec!["F.Cu".to_string(), "B.Cu".to_string()],
        }];
        let helper = Path::new("tools/freeroute_autoroute.py");
        for argv in [
            build_command(&request, helper, Path::new("fr.jar"), Path::new("java")),
            build_command_fastroute(&request, helper, Path::new("fastroute")),
            build_command_oxitrace(&request, helper, Path::new("oxitrace")),
        ] {
            let joined = argv.join(" ");
            assert!(
                joined.contains("--net-layers ETH_TXP=F.Cu,B.Cu"),
                "{joined}"
            );
        }
        let unpinned =
            build_command_fastroute(&super::tests::request(), helper, Path::new("fastroute"));
        assert!(!unpinned.join(" ").contains("--net-layers"));
    }

    #[test]
    fn a_missing_pcbnew_is_diagnosed_as_a_configuration_problem_not_a_crash() {
        // The interpreter that ships with KiCad is rarely the `python3` first
        // on PATH, so this is the common first-run failure. It has to name the
        // module and the fix rather than presenting a Python traceback as an
        // engine crash.
        let output = invocation(
            "Traceback (most recent call last):\n  File \"tools/freeroute_autoroute.py\", line 24\nModuleNotFoundError: No module named 'pcbnew'\n",
            Some(1),
        );
        let failure = check_process_outcome(RouterEngine::Freerouting, HELPER, &output, &request())
            .expect_err("a missing module is a failure");
        assert_eq!(
            failure.reason,
            RouterFailureReason::PythonBindingsMissing,
            "{failure:?}"
        );
        assert!(failure.reason.is_unavailable(), "it is a setup problem");
        assert!(
            failure.remediation.contains("SYNTH_FREEROUTING_PYTHON"),
            "the fix must be stated: {failure:?}"
        );
    }

    #[test]
    fn any_other_nonzero_exit_is_still_a_crash() {
        let output = invocation("Segmentation fault (core dumped)\n", Some(139));
        let failure = check_process_outcome(RouterEngine::Freerouting, HELPER, &output, &request())
            .expect_err("non-zero exit is a failure");
        assert_eq!(failure.reason, RouterFailureReason::Crashed, "{failure:?}");
    }

    #[test]
    fn the_ses_result_is_not_written_over_the_session_log() {
        // Both used to point at the same path, so writing the engine's console
        // output clobbered the SES and the actual route was lost.
        let request = request();
        assert_ne!(
            request.ses_path(),
            request.session_log_path(),
            "the SES and the console log are different artifacts"
        );
        assert!(request.ses_path().to_string_lossy().ends_with(".ses"));
    }

    #[test]
    fn the_command_pins_the_limits_rather_than_leaving_them_unbounded() {
        let joined = argv(&request());
        assert!(joined.contains("--passes 40"), "{joined}");
        assert!(joined.contains("--threads 4"), "{joined}");
        assert!(joined.contains("--jar"), "{joined}");
        assert!(joined.contains("--java"), "{joined}");
        // Routing from a clean netlist is the difference between a real
        // route and stale copper that looks like one.
        assert!(joined.contains("--clean-netlist"), "{joined}");
        // The retained session and report are what make a failed run
        // diagnosable.
        assert!(joined.contains("--ses-output"), "{joined}");
        assert!(joined.contains("--report"), "{joined}");
    }

    #[test]
    fn the_router_is_handed_the_baseline_never_the_delivery_path() {
        let args = build_command(
            &request(),
            Path::new("/repo/tools/freeroute_autoroute.py"),
            Path::new("jar"),
            Path::new("java"),
        );
        assert!(args[1].ends_with("demo.synth.kicad_pcb"), "{args:?}");
        assert!(args[2].ends_with("demo.freerouting.kicad_pcb"), "{args:?}");
    }

    #[test]
    fn a_reduced_pass_count_reaches_the_command() {
        let request = RouteRequest {
            limits: RouterLimits::default().with_passes(3).with_threads(1),
            ..request()
        };
        let joined = argv(&request);
        assert!(joined.contains("--passes 3"), "{joined}");
        assert!(joined.contains("--threads 1"), "{joined}");
    }

    #[test]
    fn cleaning_the_netlist_can_be_turned_off_and_says_so() {
        // Kept configurable because it is genuinely useful when re-routing
        // a board with trusted existing copper, but the default is the one
        // that makes results attributable.
        let request = RouteRequest {
            freerouting: FreeroutingOptions {
                clean_netlist: false,
                retain_session: false,
            },
            ..request()
        };
        let joined = argv(&request);
        assert!(!joined.contains("--clean-netlist"), "{joined}");
        assert!(joined.contains("--no-retain-session"), "{joined}");
    }

    #[test]
    fn via_in_pad_reaches_the_helper_only_when_approved() {
        assert!(!argv(&request()).contains("--allow-via-in-pad"));
        let mut approved = request();
        approved.policy.allow_via_in_pad = true;
        assert!(argv(&approved).contains("--allow-via-in-pad"));
    }

    #[test]
    fn the_helper_is_told_the_via_is_filled_only_when_the_process_fills_it() {
        let mut overridden = request();
        overridden.policy.allow_via_in_pad = true;
        overridden.policy.process_fills_via_in_pad = false;
        assert!(!argv(&overridden).contains("--filled-via-in-pad"));
        let mut filled = request();
        filled.policy.process_fills_via_in_pad = true;
        assert!(
            !argv(&filled).contains("--filled-via-in-pad"),
            "a capable process the board did not ask for grants nothing"
        );
        filled.policy.allow_via_in_pad = true;
        assert!(argv(&filled).contains("--filled-via-in-pad"));
    }

    #[test]
    fn statistics_come_from_the_board_that_was_written() {
        let board =
            crate::pcb_read::PcbBoard::parse(crate::pcb_read::SAMPLE_BOARD).expect("parses");
        let report = FreeroutingReport {
            imported_segments: Some(999),
            imported_vias: Some(111),
            ..FreeroutingReport::default()
        };
        let statistics = statistics_from(Some(&board), Some(&report));
        assert_eq!(statistics.segments, 3);
        assert_eq!(statistics.vias, 1);
        // The engine's claim is recorded but is not what gets counted.
        assert_eq!(
            statistics
                .engine_findings
                .get("claimed_imported_segments")
                .map(String::as_str),
            Some("999")
        );
        assert!(statistics.wire_length_mm > 0.0);
    }

    #[test]
    fn a_missing_report_leaves_statistics_from_the_board_alone() {
        let board =
            crate::pcb_read::PcbBoard::parse(crate::pcb_read::SAMPLE_BOARD).expect("parses");
        let statistics = statistics_from(Some(&board), None);
        assert_eq!(statistics.segments, 3);
        assert!(statistics.engine_findings.is_empty());
    }

    #[test]
    fn an_unreadable_board_yields_zero_copper_rather_than_a_guess() {
        let statistics = statistics_from(None, None);
        assert_eq!(statistics.segments, 0);
        assert_eq!(statistics.vias, 0);
        assert_eq!(statistics.wire_length_mm, 0.0);
    }

    #[test]
    fn installing_replaces_the_delivered_board_and_leaves_the_baseline() {
        let dir = std::env::temp_dir().join(format!("synth_fr_install_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let baseline = dir.join("demo.synth.kicad_pcb");
        let candidate = dir.join("demo.freerouting.kicad_pcb");
        let delivered = dir.join("demo.kicad_pcb");
        std::fs::write(&baseline, b"(kicad_pcb baseline)").expect("baseline");
        std::fs::write(&candidate, b"(kicad_pcb routed)").expect("candidate");

        let subject = Candidate {
            candidate_path: candidate,
            artifacts: RouteArtifacts::default(),
            provenance: RouterProvenance::default(),
            statistics: RouteStatistics::default(),
        };
        subject.install(&delivered).expect("install");

        assert_eq!(
            std::fs::read_to_string(&baseline).unwrap(),
            "(kicad_pcb baseline)"
        );
        assert_eq!(
            std::fs::read_to_string(&delivered).unwrap(),
            "(kicad_pcb routed)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
