// SPDX-License-Identifier: Apache-2.0

//! The KiCadRoutingTools adapter.
//!
//! KiCadRoutingTools is optional and must be selected explicitly, because
//! it is an external checkout with its own Python environment rather than
//! something the project installs. An absent checkout produces a
//! capability error naming what to point at — never a silent switch to
//! another engine.
//!
//! Its policy knobs (escalation, fab tier, via-in-pad clearance) live in
//! [`KiCadRoutingToolsOptions`] and are forwarded only here. Keeping them
//! out of the shared contract is deliberate: a flag this engine honours and
//! FreeRouting ignores would be worse than no flag at all, because the
//! run record would imply a constraint that was never applied.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::capability::KRT_ENTRYPOINT;
use crate::contract::{FabricationPolicy, KiCadRoutingToolsOptions, RouteRequest, RouterEngine};
use crate::failure::{RouterFailure, RouterFailureReason, RouterStage};
use crate::freerouting::Candidate;
use crate::result::{RouteArtifacts, RouteStatistics, RouterProvenance};

/// The helper script that drives the external `py_router/route.py`.
pub const HELPER: &str = "kicad_routing_tools_route.py";

/// The helper's exit status when a package it was told to escape was not
/// escaped. Mirrors `ESCAPE_FAILED` in the helper; the general router never
/// ran, so there is no board.
pub const ESCAPE_FAILED_EXIT: i32 = 4;

/// KiCadRoutingTools' own JSON route summary, as written by the engine.
///
/// Fields the engine may omit are optional; the fields Synth relies on
/// for policy (the open-net lists and the via-in-pad count) are also
/// optional, and their absence is treated as "unknown" rather than "none",
/// so a report that does not mention via-in-pad cannot be read as proof
/// that there is none.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct KrtReport {
    #[serde(default)]
    pub successful: Option<usize>,
    #[serde(default)]
    pub failed: Option<usize>,
    #[serde(default)]
    pub total_vias: Option<usize>,
    #[serde(default)]
    pub total_time: Option<f64>,
    #[serde(default)]
    pub failed_single: Vec<String>,
    #[serde(default)]
    pub open_single: Vec<String>,
    #[serde(default)]
    pub failed_multipoint: Vec<String>,
    #[serde(default)]
    pub design_rules: DesignRules,
    #[serde(default)]
    pub via_in_pad: ViaInPad,
    /// The via cost the operator asked for, written by the helper; absent
    /// when none was requested.
    #[serde(default)]
    pub requested_via_cost: Option<u32>,
    /// The via cost of the attempt that wrote this board: a number, or
    /// `default` for the engine's own.
    #[serde(default)]
    pub via_cost: Option<String>,
    /// Written by the adapter's helper when it ran in diagnosis-speed mode.
    #[serde(default)]
    pub fast: Option<bool>,
    /// `--quick` level KRT was given; 0 for a shipping route.
    #[serde(default)]
    pub quick_level: Option<u8>,
    /// The helper preserved a resumable board across bounded KRT passes.
    #[serde(default)]
    pub checkpointed: Option<bool>,
    /// Whether the completed checkpoint selection covered the entire board.
    #[serde(default)]
    pub complete: Option<bool>,
    /// Whether all selected net batches passed KRT's final connectivity check.
    #[serde(default)]
    pub selected_nets_complete: Option<bool>,
    #[serde(default)]
    pub completed_batches: Option<usize>,
    /// Batches that wrote a board snapshot, including incomplete batches.
    #[serde(default)]
    pub saved_batches: Option<usize>,
    #[serde(default)]
    pub total_batches: Option<usize>,
    #[serde(default)]
    pub requested_nets: Option<usize>,
    /// Net names connected on checkpoint readback, or reported by complete batches.
    #[serde(default)]
    pub completed_nets: Vec<String>,
    /// Net names that still need a routing attempt or connectivity review.
    #[serde(default)]
    pub remaining_nets: Vec<String>,
    /// Nets KRT reported as broken by any pass in this checkpoint.
    #[serde(default)]
    pub reported_reopened_nets: Vec<String>,
    /// Whether the retry list was read from final checkpoint copper by KRT.
    #[serde(default)]
    pub checked_checkpoint_nets: bool,
}

impl KrtReport {
    /// Nets the engine could not connect.
    #[must_use]
    pub fn open_nets(&self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        names.extend(self.failed_single.iter().cloned());
        names.extend(self.open_single.iter().cloned());
        names.extend(self.failed_multipoint.iter().cloned());
        names.sort();
        names.dedup();
        names
    }

    /// Whether the engine's own policy floor was satisfied.
    ///
    /// Recorded, never trusted: a key the engine reported but did not
    /// deliver is exactly the case a router's self-assessment misses.
    #[must_use]
    pub fn below_floor(&self) -> Vec<String> {
        let mut below = Vec::new();
        for (key, floor) in &self.design_rules.board_floors {
            if let Some(delivered) = self.design_rules.min_delivered.get(key)
                && *delivered + 1e-9 < *floor
            {
                below.push(format!(
                    "{key}: delivered {delivered:.4} mm is below the board floor {floor:.4} mm"
                ));
            }
        }
        below
    }
}

/// The rule minima KiCadRoutingTools reports on.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct DesignRules {
    /// Minimums the board itself declares.
    #[serde(default)]
    pub board_floors: BTreeMap<String, f64>,
    /// Minimums the engine actually delivered.
    #[serde(default)]
    pub min_delivered: BTreeMap<String, f64>,
}

/// The engine's via-in-pad accounting.
#[derive(Debug, Clone, Default, PartialEq, serde::Deserialize)]
pub struct ViaInPad {
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub locations: Vec<String>,
}

/// The fabrication tier handed to the engine.
///
/// `auto` lets the engine choose a fabrication tier, and an advanced tier
/// permits a finer drill than the board's declared process. On the Class C
/// board that produced 11 filled-and-capped vias at a 0.2 mm drill against a
/// declared 0.3 mm floor: manufacturable somewhere, just not where this board
/// says it is being built. An explicit operator choice still wins; `auto` now
/// resolves against the floor the board declared instead of against the
/// engine's judgement.
fn fab_tier(request: &RouteRequest) -> String {
    let options = &request.kicad_routing_tools;
    if options.fab_tier != "auto" {
        options.fab_tier.clone()
    } else if request.policy.min_drill_diameter_nm <= 200_000 {
        "advanced".to_string()
    } else {
        "standard".to_string()
    }
}

/// The engine's fab-floor file, derived from the board's manufacturing profile.
///
/// `--fab-tier advanced` is JLCPCB's generic capability, not this board's: it
/// pins a 0.1 mm drill up to 0.15 and its escape track defaults to 0.3 mm. A
/// board that declared a finer process (a 0.1 mm HDI drill) has to hand that
/// process to the engine, or every stage is held to the tier instead.
fn profile_fab_overrides(policy: &FabricationPolicy) -> String {
    use std::fmt::Write as _;
    let mut text = String::from(
        "# Derived from the board's manufacturing profile; the engine's own\n\
         # tier is a generic capability, this is the process the board ships to.\n",
    );
    let mut line = |key: &str, nm: i64| {
        if nm > 0 {
            let _ = writeln!(text, "{key} = {:.4}", synth_ir::Length(nm).to_mm());
        }
    };
    // A drill with no declared annular ring would write a via with no copper
    // ring at all, which no shop can make; leave the diameter to the engine.
    if policy.min_drill_diameter_nm > 0 && policy.min_annular_ring_nm > 0 {
        line(
            "via_diameter",
            policy.min_drill_diameter_nm + 2 * policy.min_annular_ring_nm,
        );
    }
    line("via_drill", policy.min_drill_diameter_nm);
    line("track_width", policy.min_track_width_nm);
    line("clearance", policy.min_clearance_nm);
    line("annular", policy.min_annular_ring_nm);
    line("board_edge", policy.min_copper_to_edge_nm);
    text
}

/// Write the profile's floor file beside the run's other KRT artifacts.
fn write_profile_fab_overrides(request: &RouteRequest) -> Result<PathBuf, RouterFailure> {
    let path = request
        .out_dir
        .join(format!("{}.krt-fab-overrides.txt", request.stem));
    std::fs::write(&path, profile_fab_overrides(&request.policy)).map_err(|error| {
        RouterFailure::io(
            RouterEngine::KiCadRoutingTools,
            format!(
                "cannot write the board's fab floors to {}: {error}",
                path.display()
            ),
        )
    })?;
    Ok(path)
}

/// The escape sizes the profile permits: the process floor, for every package.
///
/// Measured without the via flags, the escape placed 11 vias under the
/// fabrication minimum drill; without the track width, the engine's 0.3 mm
/// default cannot fit the 0.4 mm pitch of a DF40 connector and the escape only
/// completes by descending to the board's floors. The floor is what a package
/// at that pitch needs, but it is the process *minimum*, not a design choice:
/// a coarser package (a 0.8 or 1.0 mm BGA) is escaped at the same minimum
/// track, clearance and drill, which fits but costs etch yield and, on an HDI
/// process, price. Power and ground balls escape at it too, through a stub and
/// a minimum-drill via that carry little current. Sizing the track from the
/// pitch and keeping the floor as its lower bound is a known gap (it needs the
/// pad size, which the escape plan does not read yet).
fn push_escape_floors(args: &mut Vec<String>, policy: &FabricationPolicy) {
    let drill_nm = policy.min_drill_diameter_nm;
    // A zero field is "no declared floor": leave the flag off so the engine's
    // or the adapter's own default applies, never a literal 0 mm.
    let mut flag = |name: &str, nm: i64| {
        if nm > 0 {
            args.push(name.to_string());
            args.push(format!("{:.4}", synth_ir::Length(nm).to_mm()));
        }
    };
    flag("--escape-via-drill", drill_nm);
    if drill_nm > 0 && policy.min_annular_ring_nm > 0 {
        flag(
            "--escape-via-size",
            drill_nm + 2 * policy.min_annular_ring_nm,
        );
    }
    flag("--escape-track-width", policy.min_track_width_nm);
    // Left unsaid, the adapter's own 0.1 mm clearance default applies,
    // which is under both this floor and the engine's 0.25 mm.
    flag("--escape-clearance", policy.min_clearance_nm);
}

/// Build the command line for a KiCadRoutingTools run.
///
/// Pure, so the argv — including the fact that no FreeRouting flag ever
/// appears here — is assertable without a checkout. `fab_overrides` is the
/// resolved floor file: the operator's, or the one derived from the profile.
fn append_default_track_width(args: &mut Vec<String>, min_track_width_nm: i64) {
    if min_track_width_nm > 0 {
        args.extend([
            "--track-width".to_string(),
            format!("{:.4}", synth_ir::Length(min_track_width_nm).to_mm()),
        ]);
    }
}

#[must_use]
pub fn build_command(
    request: &RouteRequest,
    python: &Path,
    helper: &Path,
    repo: &Path,
    fab_overrides: &Path,
) -> Vec<String> {
    let options: &KiCadRoutingToolsOptions = &request.kicad_routing_tools;
    let mut args = vec![
        helper.display().to_string(),
        request.router_input_path().display().to_string(),
        request.candidate_path().display().to_string(),
        "--repo".to_string(),
        repo.display().to_string(),
        "--python".to_string(),
        python.display().to_string(),
        "--stats".to_string(),
        request.krt_stats_path().display().to_string(),
        "--wall-clock-budget-seconds".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
        "--escalation".to_string(),
        options.escalation.as_str().to_string(),
        "--fab-tier".to_string(),
        fab_tier(request),
        // The general router keeps its vias off every pad, whatever the board
        // declared (#432). `requires via_in_pad` permits the declared escape;
        // passed to the router as the engine's `-1` sentinel it also let the
        // maze router drop vias into any pad it liked, which put 95 of them
        // into the pads of a regulator and passives on the CM4 carrier.
        "--same-net-pad-clearance".to_string(),
        format!("{:.4}", options.same_net_pad_clearance_mm),
    ];
    // The permission reaches the escape stage alone, as the permission. The
    // escape runs before the router and decides whether to put a via under a
    // pad; without the flag the fanout escaped under-pad on every dense grid,
    // including boards that never declared `requires via_in_pad` and tiers
    // that cannot fill one.
    if request.policy.allow_via_in_pad {
        args.push("--allow-via-in-pad".to_string());
    }
    args.extend([
        "--fab-overrides".to_string(),
        fab_overrides.display().to_string(),
    ]);
    // The profile floor file constrains the fabrication ladder, but KRT's
    // generic maze defaults to the KiCad Default netclass width (often
    // 0.2 mm). Fine-pitch board nets that have no explicit KiCad class would
    // then be routed at that wider default even when the declared process
    // permits a narrower legal track. Pass the board floor as the router's
    // default; explicitly assigned netclasses still retain their own widths.
    append_default_track_width(&mut args, request.policy.min_track_width_nm);
    if options.strict_sizes {
        args.push("--strict-sizes".to_string());
    }
    if let Some(cost) = options.via_cost {
        args.extend(["--via-cost".to_string(), cost.to_string()]);
    }
    if let Some(step) = options.grid_step_mm {
        args.extend(["--grid-step".to_string(), format!("{step:.4}")]);
    }
    for pattern in &options.net_patterns {
        args.extend(["--net-pattern".to_string(), pattern.clone()]);
    }
    for pattern in &options.rip_existing_net_patterns {
        args.push(format!("--rip-existing-net-pattern={pattern}"));
    }
    if options.checkpoint_batch_size > 0 {
        args.extend([
            "--checkpoint-batch-size".to_string(),
            options.checkpoint_batch_size.to_string(),
        ]);
    }
    // A pinned net is routed on its own layers before the general pass, so
    // the general router meets it as finished copper rather than free to
    // move it onto a layer the design ruled out.
    for pin in &request.net_layers {
        args.extend([
            "--net-layers".to_string(),
            format!("{}={}", pin.net, pin.layers.join(",")),
        ]);
    }
    // Hand every dense grid array to the escape engine before the general
    // router sees the board. Left to the maze router, a 0.8 mm ball grid comes
    // back with a stub on every lane rather than an escape under every pad.
    //
    // Measured on the Class C board: driving this from `escape::analyse`
    // instead — the packages that *cannot* be escaped at the floor — fanned
    // out the two 0.5 mm connectors and skipped the 121-ball BGA, because
    // 0.8 mm clears the 0.687 mm two vias need between centres. Needing an
    // escape and failing one are different questions.
    let candidates = escape_plan(request);
    let escaping = !candidates.is_empty();
    if escaping {
        push_escape_floors(&mut args, &request.policy);
        for spec in candidates {
            args.extend(["--fanout-component".to_string(), spec]);
        }
        // Which of those the design asked for, as opposed to which the
        // geometry selected. An escape stage that fails fails the route for
        // either, because a grid array handed to the maze router unescaped
        // is the board this stage exists to prevent. The difference is the
        // via-in-pad gate: a declared under-pad escape the board cannot
        // fabricate fails, where a selected one is skipped, since the board's
        // own rules declined it and nothing was promised about it.
        let off: std::collections::BTreeSet<&str> =
            request.escapes_off.iter().map(String::as_str).collect();
        for escape in &request.escapes {
            if !off.contains(escape.refdes.as_str()) {
                args.extend(["--escape-required".to_string(), escape.refdes.clone()]);
            }
        }
    }
    let perimeter = perimeter_plan(request);
    if !perimeter.is_empty() && !escaping {
        // The stub is routed to the board's clearance floor, not the adapter's
        // own 0.1 mm default, for the reason the grid-array escape is.
        args.extend([
            "--escape-clearance".to_string(),
            format!(
                "{:.4}",
                synth_ir::Length(request.policy.min_clearance_nm).to_mm()
            ),
        ]);
    }
    if escaping || !perimeter.is_empty() {
        // And drawn at the board's track floor: left unsaid, the perimeter
        // engine (and the inner-ring fallback of a grid-array escape) lays
        // every stub at its own 0.1 mm default, under a 0.127 mm floor, and
        // KiCad's DRC rejects each one as a track-width error.
        args.extend([
            "--escape-track-width".to_string(),
            format!(
                "{:.4}",
                synth_ir::Length(request.policy.min_track_width_nm).to_mm()
            ),
        ]);
    }
    for refdes in perimeter {
        args.extend(["--perimeter-component".to_string(), refdes]);
    }
    if let Some(ordering) = &options.ordering {
        args.extend(["--ordering".to_string(), ordering.clone()]);
    }
    if options.fast {
        // Reaches the helper, which turns it into KRT's `--quick 2` and
        // drops the retry ladders. It must not be inferred from a short
        // wall clock: an operator who lowers --router-timeout still wants
        // a shipping route if it finishes in time.
        args.push("--fast".to_string());
    }
    args
}

/// Removes the candidate a previous run left in the output directory, with the
/// project, project-local and rules files the engine wrote beside it. The engine
/// reads the project beside its output as its starting rules, so a leftover one
/// from an earlier export of an earlier revision decides how this export routes:
/// the same source gave 70 vias in a reused directory and 66, three of them in
/// pads, in a fresh one.
fn remove_previous_candidate(candidate: &Path) {
    for extension in ["kicad_pcb", "kicad_pro", "kicad_prl", "kicad_dru"] {
        let _ = std::fs::remove_file(candidate.with_extension(extension));
    }
}

/// Which packages to escape, and how, as `REFDES[:method[:layers]]`.
///
/// Three inputs, in precedence order. A package the design declared `escape
/// { off }` on is never escaped, because refusing is the stronger statement
/// and escaping it anyway would be the worse failure. A package the design
/// declared an `escape { … }` block on is escaped as asked, even if the
/// geometry would not have selected it — being able to say so is the point
/// of the declaration. Everything else falls back to the dense grid arrays,
/// because a 0.8 mm ball grid left to a maze router comes back with a stub
/// on every lane whether or not the design thought to mention it.
fn escape_plan(request: &RouteRequest) -> Vec<String> {
    let off: std::collections::BTreeSet<&str> =
        request.escapes_off.iter().map(String::as_str).collect();
    let declared: std::collections::BTreeSet<&str> =
        request.escapes.iter().map(|e| e.refdes.as_str()).collect();

    let mut plan: Vec<String> = request
        .escapes
        .iter()
        .filter(|e| !off.contains(e.refdes.as_str()))
        .map(|e| {
            let method = e.method.clone().unwrap_or_default();
            if e.layers.is_empty() && method.is_empty() {
                e.refdes.clone()
            } else {
                format!("{}:{}:{}", e.refdes, method, e.layers.join(","))
            }
        })
        .collect();

    for refdes in crate::escape::grid_arrays_in_baseline(request) {
        if !off.contains(refdes.as_str()) && !declared.contains(refdes.as_str()) {
            plan.push(refdes);
        }
    }
    plan
}

/// Fine-pitch perimeter packages to give an escape stub before routing.
///
/// A package the design declared `escape { off }` on is left alone, and one
/// that is a grid array is escaped by [`escape_plan`] instead.
fn perimeter_plan(request: &RouteRequest) -> Vec<String> {
    let off: std::collections::BTreeSet<&str> =
        request.escapes_off.iter().map(String::as_str).collect();
    crate::escape::fine_pitch_perimeter_in_baseline(request)
        .into_iter()
        .filter(|refdes| !off.contains(refdes.as_str()))
        .collect()
}

/// Run KiCadRoutingTools over the request's baseline.
#[allow(clippy::too_many_lines)]
pub fn route(request: &RouteRequest) -> Result<Candidate, RouterFailure> {
    let repo = resolve_repo(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Capability,
            RouterFailureReason::CheckoutMissing,
            "no KiCadRoutingTools checkout configured; pass --kicad-routing-tools-repo or \
             set KICAD_ROUTING_TOOLS_REPO",
        )
    })?;
    if !repo.join(KRT_ENTRYPOINT).is_file() {
        return Err(RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Capability,
            RouterFailureReason::CheckoutMissing,
            format!(
                "{} is not a KiCadRoutingTools checkout: {KRT_ENTRYPOINT} is missing",
                repo.display()
            ),
        ));
    }
    let python = resolve_python(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Capability,
            RouterFailureReason::PythonMissing,
            "no Python interpreter found; pass --kicad-routing-tools-python",
        )
    })?;
    let helper = crate::repo_tool(&request.tools, HELPER).ok_or_else(|| {
        RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Capability,
            RouterFailureReason::NotInstalled,
            format!("{HELPER} was not found in {}", crate::TOOL_SEARCH),
        )
    })?;

    // The duplicate-run guard is held by `crate::route`, the single
    // supported entry point. Taking it again here would refuse every run.

    remove_previous_candidate(&request.candidate_path());
    if let Some(parent) = request.candidate_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    check_baseline(request)?;
    // The engine's tier is a generic capability; driving it at the board's
    // own process is what keeps a fine-pitch escape from being designed at a
    // drill and track the pitch cannot take. An operator's floor file
    // replaces the derived one; the escape sizes still come from the profile.
    let fab_overrides = match &request.kicad_routing_tools.fab_overrides {
        Some(path) => path.clone(),
        None => write_profile_fab_overrides(request)?,
    };
    let argv = build_command(request, &python, &helper, &repo, &fab_overrides);
    let start = std::time::Instant::now();
    let mut report_progress = |line: &str| {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        // Preserve useful per-net and per-batch status without flooding an
        // interactive terminal with the router's A* diagnostics. The full
        // transcript is still retained in the session log and JSON report.
        let progress = line.starts_with("Routing net ")
            || line.starts_with("escaping ")
            || line.starts_with("Found ")
            || line.starts_with("  Pads:")
            || line.starts_with("  Grid:")
            || line.starts_with("  Escaped:")
            || line.starts_with("  Unescaped:")
            || line.starts_with("  Via-in-pad:")
            || line.starts_with("Single-ended:")
            || line.starts_with("Differential:")
            || line.starts_with("Rescue pass:")
            || line.starts_with("Checkpoint batch ")
            || line.starts_with("checkpoint batch ")
            || line.starts_with("Saving checkpoint")
            || line.starts_with("saved checkpoint")
            || line.starts_with("KRT batch ")
            || line.starts_with("Batch ")
            || line.starts_with("ERROR:")
            || line.starts_with("WARNING:");
        if progress {
            eprintln!("KRT progress: {line}");
        }
    };
    let invocation = crate::process::run_heard(
        &python,
        &argv,
        request.limits.wall_clock,
        request.limits.max_output_bytes,
        &mut report_progress,
    )
    .map_err(|error| {
        RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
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

    let log_path = request.session_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    // Append, not replace: a retry writes the same path, and a run killed
    // before it printed anything must not erase the attempt before it.
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        use std::io::Write as _;
        let header = format!(
            "=== attempt: ordering {}, wall budget {}s, {} ===\n",
            request
                .kicad_routing_tools
                .ordering
                .as_deref()
                .unwrap_or("default"),
            request.limits.wall_clock.as_secs(),
            if invocation.timed_out {
                "timed out"
            } else {
                "finished"
            },
        );
        let _ = log.write_all(header.as_bytes());
        let _ = log.write_all(invocation.combined_output().as_bytes());
    }

    let report = read_report(&request.krt_stats_path());
    let mut settings = BTreeMap::new();
    settings.insert(
        "escalation".to_string(),
        request.kicad_routing_tools.escalation.as_str().to_string(),
    );
    settings.insert(
        "fab_tier".to_string(),
        request.kicad_routing_tools.fab_tier.clone(),
    );
    settings.insert(
        "strict_sizes".to_string(),
        request.kicad_routing_tools.strict_sizes.to_string(),
    );
    settings.insert(
        "allow_via_in_pad".to_string(),
        request.policy.allow_via_in_pad.to_string(),
    );
    settings.insert(
        "fab_overrides".to_string(),
        fab_overrides.display().to_string(),
    );
    // Where the floors came from, so a result traces to the sizes that made
    // it: the engine's general pass reads the operator's file when given, the
    // escape always sizes from the profile.
    settings.insert(
        "fab_overrides_from".to_string(),
        if request.kicad_routing_tools.fab_overrides.is_some() {
            "operator"
        } else {
            "profile"
        }
        .to_string(),
    );
    settings.insert("escape_sizes_from".to_string(), "profile".to_string());
    settings.insert(
        "wall_clock_secs".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
    );
    settings.insert(
        "fast".to_string(),
        request.kicad_routing_tools.fast.to_string(),
    );
    // Discovery ran KRT's own capability manifest before this point, so the
    // run record can say the checkout was verified rather than merely found.
    settings.insert("capability_verified".to_string(), "true".to_string());

    let provenance = RouterProvenance {
        engine: RouterEngine::KiCadRoutingTools.as_str().to_string(),
        engine_version: Some(crate::capability::checkout_commit(&repo)),
        runtime_version: crate::capability::probe_runtime_version(&python),
        profile: request.profile_name.clone(),
        command: invocation.command.clone(),
        settings,
        input_hash: request.input_hash.clone(),
        output_hash: String::new(),
        source_revision: request.source_revision.clone(),
        duration_ms,
    };

    // A crashed or timed-out run is a hard failure with nothing to keep.
    // A non-zero exit *with* a board is different: the engine ran and
    // declined to call the result policy-compliant, so the copper exists
    // and is kept for review rather than discarded.
    let has_board = request.candidate_path().is_file();
    if !has_board {
        if let Some(failure) = escape_failure(&invocation) {
            return Err(failure);
        }
        crate::freerouting::check_process_outcome(
            RouterEngine::KiCadRoutingTools,
            HELPER,
            &invocation,
            request,
        )?;
    } else if invocation.timed_out || invocation.cancelled {
        return Err(crate::freerouting::check_process_outcome(
            RouterEngine::KiCadRoutingTools,
            HELPER,
            &invocation,
            request,
        )
        .expect_err("a timeout or cancellation is always a failure"));
    }
    if !has_board {
        return Err(RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Import,
            RouterFailureReason::NoOutput,
            format!(
                "KiCadRoutingTools produced no board at {}; the baseline export is \
                 preserved unchanged",
                request.candidate_path().display()
            ),
        )
        .with_exit_code(invocation.exit_code));
    }

    let board = std::fs::read_to_string(request.candidate_path())
        .ok()
        .and_then(|text| crate::pcb_read::PcbBoard::parse(&text).ok());

    let mut candidate = Candidate {
        candidate_path: request.candidate_path(),
        artifacts: RouteArtifacts {
            baseline: request.baseline_path(),
            candidate: Some(request.candidate_path()),
            delivered: Some(request.board_path.clone()),
            session_log: Some(log_path),
            router_report: Some(request.krt_stats_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance,
        statistics: statistics_from(board.as_ref(), report.as_ref()),
    };

    // The engine's own policy verdict is recorded and then re-checked
    // independently. When the two disagree, the board is handed to
    // validation anyway and the disagreement is surfaced in the report:
    // the router is not the authority on whether it met the policy.
    if invocation.exit_code != Some(0) {
        candidate
            .statistics
            .engine_findings
            .insert("engine_policy_verdict".to_string(), "rejected".to_string());
    }

    Ok(candidate)
}

/// Refuse a baseline the escape stage cannot read.
///
/// Which packages are escaped is decided from the baseline, so one that is
/// missing or does not parse would otherwise yield an empty plan, and every
/// dense package on the board would reach the general router with nothing
/// said about it. The engine is never started on such a board.
fn check_baseline(request: &RouteRequest) -> Result<(), RouterFailure> {
    crate::escape::read_baseline(request)
        .map(drop)
        .map_err(|detail| {
            RouterFailure::io(
                RouterEngine::KiCadRoutingTools,
                format!("cannot decide which packages to escape: {detail}"),
            )
        })
}

/// The failure for a run the helper stopped at the escape stage.
///
/// Reported as a rejection with the helper's own reason rather than as a
/// crash, because the helper decided not to route; the reason is its last
/// `error:` line, not the first line of output, which is whatever the pour
/// or the fanout printed before it failed.
fn escape_failure(invocation: &crate::process::Invocation) -> Option<RouterFailure> {
    if invocation.timed_out
        || invocation.cancelled
        || invocation.exit_code != Some(ESCAPE_FAILED_EXIT)
    {
        return None;
    }
    let reason = invocation
        .stderr
        .lines()
        .rev()
        .find_map(|line| line.trim().strip_prefix("error: "))
        .unwrap_or("a required escape did not run");
    Some(
        RouterFailure::for_stage(
            RouterEngine::KiCadRoutingTools,
            RouterStage::Route,
            RouterFailureReason::Rejected,
            format!("{reason}; the baseline export is preserved unchanged"),
        )
        .with_exit_code(invocation.exit_code)
        .with_remediation(
            "the retained session log has the pour or fanout stage's own error; install \
             the missing KiCadRoutingTools stage, declare a method the board can \
             fabricate in the package's `escape` block, or declare `escape { off }`",
        ),
    )
}

/// Both resolvers are shared with capability discovery so the path an engine
/// is *reported* available at is the path it actually runs from.
fn resolve_repo(tools: &crate::tools::ToolPaths) -> Option<PathBuf> {
    crate::capability::resolve_krt_repo(tools)
}

fn resolve_python(tools: &crate::tools::ToolPaths) -> Option<PathBuf> {
    crate::capability::resolve_python(tools)
}

fn read_report(path: &Path) -> Option<KrtReport> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn checkpoint_findings(report: &KrtReport, findings: &mut BTreeMap<String, String>) {
    let Some(checkpointed) = report.checkpointed else {
        return;
    };
    findings.insert("checkpointed".to_string(), checkpointed.to_string());
    findings.insert(
        "checkpoint_complete".to_string(),
        report.complete.unwrap_or(false).to_string(),
    );
    findings.insert(
        "checkpoint_selected_nets_complete".to_string(),
        report.selected_nets_complete.unwrap_or(false).to_string(),
    );
    for (key, value) in [
        ("checkpoint_completed_batches", report.completed_batches),
        ("checkpoint_saved_batches", report.saved_batches),
        ("checkpoint_total_batches", report.total_batches),
        ("checkpoint_requested_nets", report.requested_nets),
    ] {
        findings.insert(
            key.to_string(),
            value.map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        );
    }
    for (key, value) in [
        ("checkpoint_completed_nets", &report.completed_nets),
        ("checkpoint_remaining_nets", &report.remaining_nets),
        (
            "checkpoint_reported_reopened_nets",
            &report.reported_reopened_nets,
        ),
    ] {
        findings.insert(
            key.to_string(),
            serde_json::to_string(value).unwrap_or_else(|_| "[]".to_string()),
        );
    }
    findings.insert(
        "checkpoint_retry_net_source".to_string(),
        if report.checked_checkpoint_nets {
            "krt_checkpoint_readback"
        } else {
            "batch_results"
        }
        .to_string(),
    );
}

fn report_findings(report: &KrtReport) -> BTreeMap<String, String> {
    let mut findings = BTreeMap::new();
    for (key, value) in [
        (
            "claimed_successful",
            report
                .successful
                .map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        ),
        (
            "claimed_total_vias",
            report
                .total_vias
                .map_or_else(|| "unknown".to_string(), |n| n.to_string()),
        ),
        (
            "via_cost",
            report
                .via_cost
                .clone()
                .unwrap_or_else(|| "unknown".to_string()),
        ),
        (
            "requested_via_cost",
            report
                .requested_via_cost
                .map_or_else(|| "none".to_string(), |cost| cost.to_string()),
        ),
        ("claimed_via_in_pad", report.via_in_pad.count.to_string()),
    ] {
        findings.insert(key.to_string(), value);
    }
    if report.fast.unwrap_or(false) {
        findings.insert("fast_mode".to_string(), "true".to_string());
        findings.insert(
            "quick_level".to_string(),
            report.quick_level.unwrap_or(0).to_string(),
        );
    }
    checkpoint_findings(report, &mut findings);
    let below = report.below_floor();
    findings.insert(
        "rules_below_board_floor".to_string(),
        if below.is_empty() {
            "none reported".to_string()
        } else {
            below.join("; ")
        },
    );
    findings
}

/// Statistics for the candidate.
///
/// Copper counts come from the board that was written. The engine's own
/// counts and open-net list are recorded under `engine_findings`: they are
/// provenance and, when they disagree with the re-derived connectivity,
/// evidence that the board needs a human.
#[must_use]
pub fn statistics_from(
    board: Option<&crate::pcb_read::PcbBoard>,
    report: Option<&KrtReport>,
) -> RouteStatistics {
    let mut statistics = RouteStatistics::default();
    if let Some(report) = report {
        let open = report.open_nets();
        statistics.open_net_names.clone_from(&open);
        // A count-only failure names no net but still leaves the route incomplete.
        statistics.open_nets = open.len().max(report.failed.unwrap_or(0));
        statistics.engine_findings = report_findings(report);
    }
    if let Some(board) = board {
        statistics.segments = board.segments.len();
        statistics.vias = board.vias.len();
        statistics.wire_length_mm = board.wire_length_mm();
    }
    statistics
}

/// Replace the track and via counts with those of the board as it is now.
///
/// [`statistics_from`] reads the board the router wrote. Synth then repairs
/// that candidate (it prunes dangling stubs and adds island ties and return
/// vias), so the counts of the delivered board differ. The report describes
/// the delivered board, so its counts are read again after the repairs.
pub fn refresh_counts(statistics: &mut RouteStatistics, board: &crate::pcb_read::PcbBoard) {
    statistics.segments = board.segments.len();
    statistics.vias = board.vias.len();
    statistics.wire_length_mm = board.wire_length_mm();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::EscapeRequest;
    use crate::contract::{FabricationPolicy, KrtEscalation, RouterEngine, RouterLimits};

    /// `escape { off }` is the stronger statement: a design that refuses an
    /// escape must not get one because the geometry disagreed.
    #[test]
    fn a_package_declared_off_is_never_escaped() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.escapes_off = vec!["U1".to_string()];
        request.escapes = vec![EscapeRequest {
            refdes: "U1".to_string(),
            method: Some("underpad".to_string()),
            layers: vec![],
        }];

        assert!(
            escape_plan(&request).is_empty(),
            "off must beat a method on the same package"
        );
    }

    /// A declaration reaches the engine with its own method and layers, and
    /// the spec stays attached to the package it belongs to.
    #[test]
    fn a_declared_escape_carries_its_method_and_layers() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.escapes = vec![EscapeRequest {
            refdes: "U1".to_string(),
            method: Some("channel".to_string()),
            layers: vec!["In1.Cu".to_string(), "In2.Cu".to_string()],
        }];

        assert_eq!(escape_plan(&request), vec!["U1:channel:In1.Cu,In2.Cu"]);
    }

    /// A package named with no method and no layers needs no spec suffix, so
    /// the adapter's defaults apply and the argument stays legible.
    #[test]
    fn a_bare_declaration_is_just_the_refdes() {
        let mut request = RouteRequest::new(
            std::path::Path::new("board.kicad_pcb"),
            std::path::Path::new("out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.escapes = vec![EscapeRequest {
            refdes: "U7".to_string(),
            method: None,
            layers: vec![],
        }];

        assert_eq!(escape_plan(&request), vec!["U7"]);
    }

    #[test]
    fn a_layer_pin_reaches_the_engine() {
        let mut request = request();
        request.net_layers = vec![crate::NetLayers {
            net: "ETH_TXP".to_string(),
            layers: vec!["F.Cu".to_string(), "B.Cu".to_string()],
        }];
        let joined = argv(&request);
        assert!(
            joined.contains("--net-layers ETH_TXP=F.Cu,B.Cu"),
            "{joined}"
        );
        assert!(!argv(&super::tests::request()).contains("--net-layers"));
    }

    fn request() -> RouteRequest {
        let mut request = RouteRequest::new(
            Path::new("/tmp/out/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::KiCadRoutingTools,
        );
        request.stem = "demo".to_string();
        request.limits = RouterLimits::default();
        request
    }

    fn argv(request: &RouteRequest) -> String {
        build_command(
            request,
            Path::new("/usr/bin/python3"),
            Path::new("/repo/tools/kicad_routing_tools_route.py"),
            Path::new("/opt/krt"),
            Path::new("/tmp/fab-overrides.txt"),
        )
        .join(" ")
    }

    #[test]
    fn adapter_receives_the_shared_router_wall_clock_budget() {
        let request = request();
        let joined = argv(&request);
        assert!(
            joined.contains(&format!(
                "--wall-clock-budget-seconds {}",
                request.limits.wall_clock.as_secs()
            )),
            "the helper's recovery budget must match the enclosing router budget: {joined}"
        );
    }

    /// A declared escape is a promise the route has to keep or fail on, so
    /// the adapter has to say which packages were declared rather than
    /// selected by geometry.
    #[test]
    fn a_declared_escape_is_marked_required_and_an_inferred_one_is_not() {
        let (mut request, dir) = with_baseline(&grid_pads(11, 11, 0.8));
        // U1 is selected by geometry alone: no declaration, so the board's
        // via-in-pad rule may still skip it.
        let joined = argv(&request);
        assert!(joined.contains("--fanout-component U1"), "{joined}");
        assert!(
            !joined.contains("--escape-required"),
            "nothing was declared, so nothing is required: {joined}"
        );

        request.escapes.push(crate::contract::EscapeRequest {
            refdes: "U1".to_string(),
            method: None,
            layers: Vec::new(),
        });
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        assert!(
            joined.contains("--escape-required U1"),
            "a declared escape must be marked required: {joined}"
        );
    }

    /// Under-pad escape is a fabrication decision, so the stage that makes it
    /// has to be told whether the board permits one.
    #[test]
    fn the_escape_stage_is_told_whether_via_in_pad_is_permitted() {
        let mut allowed = request();
        allowed.policy.allow_via_in_pad = true;
        let joined = argv(&allowed);
        assert!(
            joined.contains("--allow-via-in-pad"),
            "a board permitting via-in-pad must say so to the escape stage: {joined}"
        );

        let mut refused = request();
        refused.policy.allow_via_in_pad = false;
        let joined = argv(&refused);
        assert!(
            !joined.contains("--allow-via-in-pad"),
            "a board that does not permit via-in-pad must not: {joined}"
        );
    }

    #[test]
    fn the_command_carries_the_policy_the_run_record_claims() {
        let request = RouteRequest {
            kicad_routing_tools: KiCadRoutingToolsOptions {
                escalation: KrtEscalation::Fab,
                fab_tier: "advanced".to_string(),
                fab_overrides: Some(PathBuf::from("/tmp/fab-floor.txt")),
                same_net_pad_clearance_mm: 0.25,
                strict_sizes: true,
                ordering: None,
                net_patterns: Vec::new(),
                rip_existing_net_patterns: Vec::new(),
                checkpoint_batch_size: 0,
                via_cost: None,
                grid_step_mm: None,
                fast: false,
            },
            ..request()
        };
        let joined = argv(&request);
        assert!(joined.contains("--escalation fab"), "{joined}");
        assert!(joined.contains("--fab-tier advanced"), "{joined}");
        assert!(
            joined.contains("--same-net-pad-clearance 0.2500"),
            "{joined}"
        );
        assert!(joined.contains("--strict-sizes"), "{joined}");
        assert!(!joined.contains("--ordering"), "{joined}");
    }

    #[test]
    fn a_chosen_net_order_reaches_the_engine() {
        let mut request = request();
        request.kicad_routing_tools.ordering = Some("inside_out".to_string());
        let joined = argv(&request);
        assert!(joined.contains("--ordering inside_out"), "{joined}");
    }

    #[test]
    fn a_chosen_grid_step_reaches_the_engine() {
        let mut request = request();
        request.kicad_routing_tools.grid_step_mm = Some(0.05);
        let joined = argv(&request);
        assert!(joined.contains("--grid-step 0.0500"), "{joined}");
    }

    #[test]
    fn selected_net_patterns_reach_the_engine() {
        let mut request = request();
        request.kicad_routing_tools.net_patterns = vec!["/CPU/*".to_string(), "+5V".to_string()];
        request.kicad_routing_tools.rip_existing_net_patterns = vec!["/FPGA/TCK".to_string()];
        let joined = argv(&request);
        assert!(joined.contains("--net-pattern /CPU/*"), "{joined}");
        assert!(joined.contains("--net-pattern +5V"), "{joined}");
        assert!(
            joined.contains("--rip-existing-net-pattern=/FPGA/TCK"),
            "{joined}"
        );
    }

    /// A baseline on disk, because the escape engine reads the board the
    /// engine will be given rather than the request.
    fn with_baseline(pads: &str) -> (RouteRequest, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "synth-krt-escape-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let mut request = RouteRequest::new(
            &dir.join("demo.kicad_pcb"),
            &dir,
            RouterEngine::KiCadRoutingTools,
        );
        request.stem = "demo".to_string();
        request.limits = RouterLimits::default();
        let board = format!(
            "(kicad_pcb\n  (version 20260206)\n  (generator \"synth-eda\")\n  \
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal) (44 \"Edge.Cuts\" user))\n  \
             (net 0 \"\")\n  (footprint \"Test:Part\"\n    (layer \"F.Cu\")\n    \
             (at 10 20)\n    (property \"Reference\" \"U1\" (at 0 -1) (layer \"F.SilkS\"))\n\
             {pads}  )\n  (gr_line (start 0 0) (end 40 0) (layer \"Edge.Cuts\") (width 0.1))\n  \
             (gr_line (start 0 0) (end 0 30) (layer \"Edge.Cuts\") (width 0.1))\n  \
             (gr_line (start 40 0) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n  \
             (gr_line (start 0 30) (end 40 30) (layer \"Edge.Cuts\") (width 0.1))\n)"
        );
        std::fs::write(request.baseline_path(), board).expect("write baseline");
        (request, dir)
    }

    /// Stepped rather than multiplied by the index, so the helper needs no
    /// `usize as f64` cast and no pedantic allow for one.
    fn grid_pads(rows: usize, cols: usize, pitch: f64) -> String {
        use std::fmt::Write as _;
        let mut pads = String::new();
        let mut n = 1;
        let mut y = 0.0_f64;
        for _ in 0..rows {
            let mut x = 0.0_f64;
            for _ in 0..cols {
                let _ = write!(
                    pads,
                    "    (pad \"{n}\" smd circle (at {x:.4} {y:.4}) (size 0.400 0.400)\n      \
                     (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {n} \"N{n}\"))\n"
                );
                x += pitch;
                n += 1;
            }
            y += pitch;
        }
        pads
    }

    /// A row of 0.65 mm pads in two rows' worth of pitch: a TSSOP-style body.
    #[allow(clippy::cast_precision_loss)]
    fn perimeter_pads(count: usize, pitch: f64) -> String {
        use std::fmt::Write as _;
        let mut pads = String::new();
        for n in 1..=count {
            let x = (n - 1) as f64 * pitch;
            let _ = write!(
                pads,
                "    (pad \"{n}\" smd roundrect (at {x:.4} 0) (size 0.400 1.500)\n      \
                 (layers \"F.Cu\" \"F.Paste\" \"F.Mask\") (net {n} \"N{n}\"))\n"
            );
        }
        pads
    }

    /// A fine-pitch perimeter package is not a grid array, so the grid-array
    /// stage never saw it and the maze router met its pads with no stub.
    /// It is handed to the adapter's perimeter stage, routed to the board's
    /// clearance floor rather than the adapter's own default, and a coarse
    /// package is not.
    #[test]
    fn a_fine_pitch_perimeter_package_is_handed_to_the_perimeter_stage() {
        let (request, dir) = with_baseline(&perimeter_pads(20, 0.65));
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        assert!(joined.contains("--perimeter-component U1"), "{joined}");
        assert!(joined.contains("--escape-clearance"), "{joined}");
        assert!(joined.contains("--escape-track-width"), "{joined}");
        assert!(
            !joined.contains("--fanout-component"),
            "a row is not a grid array: {joined}"
        );

        let (request, dir) = with_baseline(&perimeter_pads(8, 1.27));
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        assert!(!joined.contains("--perimeter-component"), "{joined}");
    }

    /// The escape engine is driven from the baseline, so the flags only
    /// appear when the board actually carries a grid array. Without this the
    /// maze router returns a 0.8 mm ball grid with a stub on every lane.
    #[test]
    fn a_grid_array_in_the_baseline_is_handed_to_the_escape_engine() {
        let (request, dir) = with_baseline(&grid_pads(11, 11, 0.8));
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        assert!(joined.contains("--fanout-component U1"), "{joined}");
        // The declared floor, not the engine's default: 0.3 mm drill plus
        // two 0.13 mm rings. Escaping with the engine's own via put 11 of
        // them under the fabrication minimum.
        assert!(joined.contains("--escape-via-drill 0.3000"), "{joined}");
        assert!(joined.contains("--escape-via-size 0.5600"), "{joined}");
        // And the clearance, which the adapter would otherwise default to
        // 0.1 mm — under this board's own 0.127 mm floor.
        assert!(joined.contains("--escape-clearance 0.1270"), "{joined}");
        assert!(joined.contains("--escape-track-width"), "{joined}");
    }

    /// The engine's own `advanced` tier is a generic JLC capability: it pins
    /// a 0.1 mm drill up to 0.15 and lays its 0.3 mm escape track. A 0.4 mm
    /// pitch can take neither, so the board's declared floors — and a track
    /// width at them — have to reach the escape stage.
    #[test]
    fn the_boards_hdi_floors_reach_the_escape_stage() {
        let (mut request, dir) = with_baseline(&grid_pads(11, 11, 0.8));
        request.policy.min_track_width_nm = 100_000;
        request.policy.min_clearance_nm = 100_000;
        request.policy.min_drill_diameter_nm = 100_000;
        request.policy.min_annular_ring_nm = 75_000;
        request.policy.min_copper_to_edge_nm = 200_000;
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        for expected in [
            "--track-width 0.1000",
            "--escape-track-width 0.1000",
            "--escape-via-drill 0.1000",
            "--escape-via-size 0.2500",
            "--escape-clearance 0.1000",
            "--fab-overrides /tmp/fab-overrides.txt",
        ] {
            assert!(joined.contains(expected), "{expected} missing: {joined}");
        }
    }

    /// A zero floor is "no declared floor": the escape flags must be left off
    /// (the engine would read `--escape-clearance 0.0000` as a real zero), and
    /// a drill-less profile must not write a via diameter on its own.
    #[test]
    fn an_undeclared_floor_is_left_off_the_escape_flags_and_the_file() {
        let mut policy = request().policy;
        policy.min_track_width_nm = 0;
        policy.min_clearance_nm = 0;
        policy.min_drill_diameter_nm = 0;
        policy.min_annular_ring_nm = 75_000;
        let mut args = Vec::new();
        push_escape_floors(&mut args, &policy);
        assert!(args.is_empty(), "{args:?}");
        let text = profile_fab_overrides(&policy);
        assert!(!text.contains("via_diameter"), "{text}");
        assert!(text.contains("annular = 0.0750"), "{text}");
    }

    /// A drill with no declared annular ring would give a via whose diameter is
    /// its drill, no copper ring at all. Neither the file nor the escape flags
    /// may carry one: the engine's or the adapter's default applies instead.
    #[test]
    fn a_drill_without_an_annular_ring_writes_no_via_size() {
        let mut policy = request().policy;
        policy.min_drill_diameter_nm = 100_000;
        policy.min_annular_ring_nm = 0;
        let mut args = Vec::new();
        push_escape_floors(&mut args, &policy);
        assert!(!args.iter().any(|a| a == "--escape-via-size"), "{args:?}");
        assert!(args.iter().any(|a| a == "--escape-via-drill"), "{args:?}");
        let text = profile_fab_overrides(&policy);
        assert!(!text.contains("via_diameter"), "{text}");
        assert!(text.contains("via_drill = 0.1000"), "{text}");
    }

    #[test]
    fn the_profile_floors_are_written_for_the_engine() {
        let mut request = request();
        request.policy.min_track_width_nm = 100_000;
        request.policy.min_clearance_nm = 100_000;
        request.policy.min_drill_diameter_nm = 100_000;
        request.policy.min_annular_ring_nm = 75_000;
        request.policy.min_copper_to_edge_nm = 200_000;
        let text = profile_fab_overrides(&request.policy);
        for line in [
            "via_diameter = 0.2500",
            "via_drill = 0.1000",
            "track_width = 0.1000",
            "clearance = 0.1000",
            "annular = 0.0750",
            "board_edge = 0.2000",
        ] {
            assert!(text.contains(line), "{line} missing from {text}");
        }
    }

    /// The resolved floor file is written into the run's own directory, so a
    /// failed or aborted route leaves the floors it used beside its other
    /// artifacts rather than in a shared temp path.
    #[test]
    fn the_profile_floors_are_written_beside_the_run() {
        let (mut request, dir) = with_baseline(&grid_pads(11, 11, 0.8));
        request.policy.min_drill_diameter_nm = 100_000;
        request.policy.min_annular_ring_nm = 75_000;
        let path = write_profile_fab_overrides(&request).expect("write the floors");
        assert_eq!(path, dir.join("demo.krt-fab-overrides.txt"));
        let text = std::fs::read_to_string(&path).expect("read the floors");
        assert!(text.contains("via_diameter = 0.2500"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A zero field is "no declared floor", not "zero millimetres": writing
    /// it would make the engine reject the file, so the key is left out and
    /// the engine's own tier floor applies.
    #[test]
    fn an_unset_profile_floor_is_left_to_the_engine() {
        let policy = FabricationPolicy {
            min_clearance_nm: 0,
            ..FabricationPolicy::default()
        };
        let text = profile_fab_overrides(&policy);
        assert!(!text.contains("clearance ="), "{text}");
    }

    /// The escape plan is read off the baseline, so a baseline that cannot be
    /// read must stop the run rather than produce an empty plan.
    #[test]
    fn a_baseline_the_escape_stage_cannot_read_fails_the_route() {
        let missing = request();
        let failure = check_baseline(&missing).expect_err("a missing baseline must fail");
        assert_eq!(failure.stage, RouterStage::Baseline);
        assert_eq!(failure.reason, RouterFailureReason::Io);
        assert!(
            failure.detail.contains("cannot be read"),
            "{}",
            failure.detail
        );

        let (malformed, dir) = with_baseline(&grid_pads(11, 11, 0.8));
        std::fs::write(malformed.baseline_path(), "(kicad_sch (version 1))").expect("write");
        let failure = check_baseline(&malformed).expect_err("a malformed baseline must fail");
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(failure.reason, RouterFailureReason::Io);
        assert!(
            failure.detail.contains("does not parse"),
            "{}",
            failure.detail
        );
    }

    #[test]
    fn a_readable_baseline_passes_the_escape_check() {
        let (request, dir) = with_baseline(&grid_pads(1, 2, 2.54));
        let checked = check_baseline(&request);
        std::fs::remove_dir_all(&dir).ok();
        assert!(checked.is_ok(), "{checked:?}");
    }

    fn invocation(exit_code: Option<i32>, stderr: &str) -> crate::process::Invocation {
        crate::process::Invocation {
            command: Vec::new(),
            stdout: "pouring planes: python route_planes.py in out\n".to_string(),
            stderr: stderr.to_string(),
            exit_code,
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            cwd: PathBuf::new(),
        }
    }

    /// A stopped escape is a rejection carrying the helper's own reason, not
    /// a crash named after whatever the child stage printed first.
    #[test]
    fn a_failed_escape_is_reported_with_the_helpers_reason() {
        let stderr = "Traceback (most recent call last):\n  boom\n\
                      error: grid-array escape of U1 failed; the route fails\n";
        let failure = escape_failure(&invocation(Some(ESCAPE_FAILED_EXIT), stderr))
            .expect("exit 4 is an escape failure");
        assert_eq!(failure.reason, RouterFailureReason::Rejected);
        assert_eq!(failure.stage, RouterStage::Route);
        assert_eq!(failure.exit_code, Some(ESCAPE_FAILED_EXIT));
        assert!(
            failure.detail.starts_with("grid-array escape of U1 failed"),
            "{}",
            failure.detail
        );
    }

    #[test]
    fn only_the_escape_exit_status_is_an_escape_failure() {
        assert!(escape_failure(&invocation(Some(1), "error: crashed\n")).is_none());
        assert!(escape_failure(&invocation(Some(0), "")).is_none());
        let mut timed_out = invocation(Some(ESCAPE_FAILED_EXIT), "");
        timed_out.timed_out = true;
        assert!(
            escape_failure(&timed_out).is_none(),
            "a timeout is reported as a timeout"
        );
    }

    /// A board with nothing dense on it must not ask for an escape at all,
    /// or every two-pad design pays for a stage it does not need.
    #[test]
    fn a_board_with_no_grid_array_asks_for_no_escape() {
        let (request, dir) = with_baseline(&grid_pads(1, 2, 2.54));
        let joined = argv(&request);
        std::fs::remove_dir_all(&dir).ok();
        for flag in [
            "--fanout-component",
            "--escape-via-drill",
            "--escape-via-size",
        ] {
            assert!(!joined.contains(flag), "{flag} leaked: {joined}");
        }
    }

    /// `auto` must resolve against the floor the board declared. Letting the
    /// engine choose produced filled-and-capped vias at a 0.2 mm drill on a
    /// board whose declared minimum was 0.3 mm.
    #[test]
    fn auto_resolves_the_fab_tier_against_the_declared_floor() {
        let (mut request, dir) = with_baseline(&grid_pads(1, 2, 2.54));
        request.kicad_routing_tools.fab_tier = "auto".to_string();
        assert!(argv(&request).contains("--fab-tier standard"));

        request.policy.min_drill_diameter_nm = 200_000;
        assert!(argv(&request).contains("--fab-tier advanced"));

        // An explicit operator choice still wins.
        request.kicad_routing_tools.fab_tier = "standard".to_string();
        assert!(argv(&request).contains("--fab-tier standard"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn no_freerouting_option_leaks_into_this_contract() {
        // A flag one engine honours and another ignores would make the run
        // record claim a constraint that was never applied.
        let joined = argv(&request());
        for leaked in [
            "--passes",
            "--threads",
            "--jar",
            "--java",
            "--clean-netlist",
        ] {
            assert!(!joined.contains(leaked), "{leaked} leaked: {joined}");
        }
    }

    #[test]
    fn no_kicad_routing_tools_option_leaks_into_the_freerouting_contract() {
        // `--repo` is deliberately absent from this list: it is a prefix
        // of `--report`, so a substring check would flag the FreeRouting
        // contract for a flag it does not carry.
        let freerouting = crate::freerouting::build_command(
            &RouteRequest::new(
                Path::new("/tmp/out/demo.kicad_pcb"),
                Path::new("/tmp/out"),
                RouterEngine::Freerouting,
            ),
            Path::new("helper.py"),
            Path::new("jar"),
            Path::new("java"),
        )
        .join(" ");
        for leaked in ["--escalation", "--fab-tier", "--repo", "--strict-sizes"] {
            assert!(
                !freerouting.split_whitespace().any(|token| token == leaked),
                "{leaked} leaked: {freerouting}"
            );
        }
    }

    /// absmach/synth#432: `requires via_in_pad` permits the declared escape,
    /// so it reaches the escape stage as `--allow-via-in-pad`; the general
    /// router keeps the positive same-net pad clearance either way.
    #[test]
    fn via_in_pad_permits_the_escape_and_never_the_general_router() {
        let permissive = RouteRequest {
            policy: FabricationPolicy {
                allow_via_in_pad: true,
                ..FabricationPolicy::default()
            },
            ..request()
        };
        let args = argv(&permissive);
        assert!(args.contains("--allow-via-in-pad"), "{args}");
        assert!(args.contains("--same-net-pad-clearance 0.1000"), "{args}");
        assert!(!args.contains("--same-net-pad-clearance -1"), "{args}");

        let strict = request();
        assert!(argv(&strict).contains("--same-net-pad-clearance 0.1000"));
    }

    /// absmach/synth#434: a board without `requires via_in_pad` gets a
    /// positive same-net pad clearance and no via-in-pad permission.
    #[test]
    fn a_board_without_via_in_pad_never_permits_one() {
        let args = argv(&request());
        assert!(!args.contains("--same-net-pad-clearance -1"), "{args}");
        assert!(!args.contains("--allow-via-in-pad"), "{args}");
    }

    #[test]
    fn a_requested_via_cost_reaches_the_helper() {
        let mut costed = request();
        costed.kicad_routing_tools.via_cost = Some(250);
        assert!(
            argv(&costed).contains("--via-cost 250"),
            "{}",
            argv(&costed)
        );
        // Absent, the helper keeps its own 1000-then-default ladder.
        assert!(!argv(&request()).contains("--via-cost"));
    }

    #[test]
    fn checkpoint_batch_size_reaches_the_helper_only_when_requested() {
        let mut checkpointed = request();
        checkpointed.kicad_routing_tools.checkpoint_batch_size = 8;
        let joined = argv(&checkpointed);
        assert!(joined.contains("--checkpoint-batch-size 8"), "{joined}");
        assert!(!argv(&request()).contains("--checkpoint-batch-size"));
    }

    /// Fast mode is explicit: the adapter asks the helper for one quick pass
    /// and does not put its own via-cost ladder on top of it.
    #[test]
    fn a_fast_request_asks_for_one_quick_pass() {
        let mut fast = request();
        fast.kicad_routing_tools.fast = true;
        let joined = argv(&fast);
        assert!(joined.contains("--fast"), "{joined}");
        assert!(
            !joined.contains("--via-cost"),
            "the helper must not run its via-cost ladder in fast mode: {joined}"
        );
        assert!(
            !argv(&request()).contains("--fast"),
            "the default route stays a shipping route"
        );
    }

    #[test]
    fn a_fast_report_records_the_quick_level() {
        let report: KrtReport = serde_json::from_str(
            r#"{"successful": 7, "failed": 2, "fast": true, "quick_level": 2}"#,
        )
        .expect("parses");
        assert_eq!(report.fast, Some(true));
        assert_eq!(report.quick_level, Some(2));
        let findings = statistics_from(None, Some(&report)).engine_findings;
        assert_eq!(findings.get("fast_mode").map(String::as_str), Some("true"));
        assert_eq!(findings.get("quick_level").map(String::as_str), Some("2"));
    }

    #[test]
    fn the_route_report_records_the_requested_and_used_via_cost() {
        let report: KrtReport = serde_json::from_str(
            r#"{"successful": 2, "failed": 0, "total_vias": 7, "requested_via_cost": 250, "via_cost": "250"}"#,
        )
        .expect("parses");
        let statistics = statistics_from(None, Some(&report));
        let finding = |key: &str| statistics.engine_findings.get(key).cloned();
        assert_eq!(finding("requested_via_cost").as_deref(), Some("250"));
        assert_eq!(finding("via_cost").as_deref(), Some("250"));
        assert_eq!(finding("claimed_total_vias").as_deref(), Some("7"));
        let unrequested = statistics_from(None, Some(&KrtReport::default()));
        assert_eq!(
            unrequested
                .engine_findings
                .get("requested_via_cost")
                .map(String::as_str),
            Some("none")
        );
    }

    #[test]
    fn the_engine_is_handed_the_baseline_and_writes_a_tagged_candidate() {
        let args = build_command(
            &request(),
            Path::new("python3"),
            Path::new("helper.py"),
            Path::new("/opt/krt"),
            Path::new("/tmp/fab-overrides.txt"),
        );
        assert!(args[1].ends_with("demo.synth.kicad_pcb"), "{args:?}");
        assert!(
            args[2].ends_with("demo.kicadroutingtools.kicad_pcb"),
            "{args:?}"
        );
    }

    #[test]
    fn a_previous_runs_project_files_do_not_start_the_next_route() {
        let dir = std::env::temp_dir().join(format!("synth-krt-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let candidate = dir.join("demo.kicadroutingtools.kicad_pcb");
        let keep = dir.join("demo.kicad_pro");
        for extension in ["kicad_pcb", "kicad_pro", "kicad_prl", "kicad_dru"] {
            std::fs::write(candidate.with_extension(extension), "stale").expect("write");
        }
        std::fs::write(&keep, "the board's own project").expect("write");
        remove_previous_candidate(&candidate);
        for extension in ["kicad_pcb", "kicad_pro", "kicad_prl", "kicad_dru"] {
            assert!(
                !candidate.with_extension(extension).exists(),
                "{extension} from an earlier run survived"
            );
        }
        assert!(keep.exists(), "the board's own project is not the engine's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_engines_open_net_list_is_collected_and_deduplicated() {
        let report = KrtReport {
            failed_single: vec!["net_3".to_string()],
            open_single: vec!["net_1".to_string(), "net_3".to_string()],
            failed_multipoint: vec!["net_9".to_string()],
            ..KrtReport::default()
        };
        assert_eq!(
            report.open_nets(),
            vec![
                "net_1".to_string(),
                "net_3".to_string(),
                "net_9".to_string()
            ]
        );
    }

    #[test]
    fn a_rule_below_the_board_floor_is_named() {
        let report = KrtReport {
            design_rules: DesignRules {
                board_floors: BTreeMap::from([
                    ("trace_width".to_string(), 0.127),
                    ("clearance".to_string(), 0.127),
                ]),
                min_delivered: BTreeMap::from([
                    ("trace_width".to_string(), 0.100),
                    ("clearance".to_string(), 0.200),
                ]),
            },
            ..KrtReport::default()
        };
        let below = report.below_floor();
        assert_eq!(below.len(), 1, "{below:?}");
        assert!(below[0].contains("trace_width"), "{below:?}");
    }

    #[test]
    fn a_rule_the_engine_did_not_report_is_not_counted_as_a_violation() {
        // Absent evidence is not evidence of a violation, and it is also
        // not evidence of compliance — which is why connectivity is
        // re-derived rather than taken from this report.
        let report = KrtReport {
            design_rules: DesignRules {
                board_floors: BTreeMap::from([("trace_width".to_string(), 0.127)]),
                min_delivered: BTreeMap::new(),
            },
            ..KrtReport::default()
        };
        assert!(report.below_floor().is_empty());
    }

    /// The repairs after the router add vias and drop stubs, so the counts of
    /// the board the router wrote are not those of the board that is delivered.
    #[test]
    fn the_counts_are_those_of_the_board_after_the_repairs() {
        let routed =
            crate::pcb_read::PcbBoard::parse(crate::pcb_read::SAMPLE_BOARD).expect("parses");
        let mut statistics = statistics_from(Some(&routed), None);
        let (segments, vias) = (statistics.segments, statistics.vias);
        assert_eq!((segments, vias), (routed.segments.len(), routed.vias.len()));

        let repaired_text = crate::pcb_read::SAMPLE_BOARD
            .replace(
                "  (segment (start 15 20) (end 15 18) (width 0.25) (layer \"F.Cu\") (net 2))\n",
                "",
            )
            .replace(
                "  (via (at 15 18)",
                "  (via (at 12 12) (size 0.8) (drill 0.4) (layers \"F.Cu\" \"B.Cu\") (net 1))\n  (via (at 15 18)",
            );
        let repaired = crate::pcb_read::PcbBoard::parse(&repaired_text).expect("parses");
        refresh_counts(&mut statistics, &repaired);

        assert_eq!(
            statistics.segments,
            segments - 1,
            "the pruned stub is not counted"
        );
        assert_eq!(statistics.vias, vias + 1, "the added via is counted");
        assert!((statistics.wire_length_mm - repaired.wire_length_mm()).abs() < 1e-9);
    }

    #[test]
    fn statistics_record_the_engines_claim_and_count_the_board() {
        let board =
            crate::pcb_read::PcbBoard::parse(crate::pcb_read::SAMPLE_BOARD).expect("parses");
        let report = KrtReport {
            successful: Some(2),
            total_vias: Some(1),
            open_single: vec!["net_7".to_string()],
            via_in_pad: ViaInPad {
                count: 2,
                locations: vec!["U1.3".to_string()],
            },
            ..KrtReport::default()
        };
        let statistics = statistics_from(Some(&board), Some(&report));
        assert_eq!(statistics.segments, 3);
        assert_eq!(statistics.vias, 1);
        assert_eq!(statistics.open_nets, 1);
        assert_eq!(statistics.open_net_names, vec!["net_7".to_string()]);
        assert_eq!(
            statistics
                .engine_findings
                .get("claimed_via_in_pad")
                .map(String::as_str),
            Some("2")
        );
    }

    #[test]
    fn statistics_identify_incomplete_checkpoint_batches() {
        let report: KrtReport = serde_json::from_str(
            r#"{"checkpointed":true,"complete":false,"completed_batches":1,"saved_batches":2,"total_batches":9,"requested_nets":267,"completed_nets":["N1"],"remaining_nets":["N2"],"reported_reopened_nets":["N3"]}"#,
        )
        .expect("checkpoint manifest parses as a route report");
        let statistics = statistics_from(None, Some(&report));
        assert_eq!(statistics.engine_findings["checkpointed"], "true");
        assert_eq!(statistics.engine_findings["checkpoint_complete"], "false");
        assert_eq!(
            statistics.engine_findings["checkpoint_completed_batches"],
            "1"
        );
        assert_eq!(statistics.engine_findings["checkpoint_saved_batches"], "2");
        assert_eq!(statistics.engine_findings["checkpoint_total_batches"], "9");
        assert_eq!(
            statistics.engine_findings["checkpoint_requested_nets"],
            "267"
        );
        assert_eq!(
            statistics.engine_findings["checkpoint_completed_nets"],
            r#"["N1"]"#
        );
        assert_eq!(
            statistics.engine_findings["checkpoint_remaining_nets"],
            r#"["N2"]"#
        );
        assert_eq!(
            statistics.engine_findings["checkpoint_reported_reopened_nets"],
            r#"["N3"]"#
        );
    }

    #[test]
    fn a_count_only_failure_marks_the_candidate_incomplete() {
        let report = KrtReport {
            failed: Some(2),
            ..KrtReport::default()
        };
        let statistics = statistics_from(None, Some(&report));
        assert_eq!(statistics.open_nets, 2);
        assert!(statistics.open_net_names.is_empty());
    }

    #[test]
    fn an_absent_summary_leaves_the_claim_fields_unknown() {
        let statistics = statistics_from(None, None);
        assert!(statistics.engine_findings.is_empty());
        assert_eq!(statistics.open_nets, 0);
        assert_eq!(statistics.open_net_names.len(), 0);
    }

    /// Each attempt runs in the same output directory, so the session log it
    /// writes must not erase the attempt before it.
    #[cfg(unix)]
    #[test]
    fn each_route_attempt_appends_to_the_session_log() {
        let (mut request, dir) = with_baseline(&grid_pads(1, 2, 2.54));
        let repo = dir.join("krt");
        std::fs::create_dir_all(repo.join("py_router")).expect("fake checkout");
        std::fs::write(repo.join("py_router/route.py"), "").expect("entrypoint");
        let python = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/stub-python.sh");
        request.tools = crate::tools::ToolPaths {
            krt_repo: Some(repo),
            krt_python: Some(python),
            ..crate::tools::ToolPaths::default()
        };
        request.limits.wall_clock = std::time::Duration::from_secs(5);
        let mode = dir.join("stub-mode");

        std::fs::write(&mode, "first").expect("first mode");
        let _ = route(&request);

        std::fs::write(&mode, "second").expect("second mode");
        request.limits.wall_clock = std::time::Duration::from_millis(300);
        let _ = route(&request);

        let log_path = request.session_log_path();
        let after_second = std::fs::read_to_string(&log_path).expect("session log after two runs");
        assert!(after_second.contains("first run output"), "{after_second}");
        assert!(after_second.contains("second run output"), "{after_second}");

        std::fs::write(&mode, "silent").expect("silent mode");
        let _ = route(&request);
        let after_kill = std::fs::read_to_string(&log_path).expect("session log after the kill");
        assert!(after_kill.contains("first run output"), "{after_kill}");
        assert!(after_kill.contains("second run output"), "{after_kill}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
