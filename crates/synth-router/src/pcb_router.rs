// SPDX-License-Identifier: Apache-2.0

//! The pcb-router adapter.
//!
//! pcb-router (Apache-2.0) is an agent-driven KiCad layout loop: BGA
//! escapes, bus routing with optional FPGA pin swaps, and DRC-checked
//! finish rounds, driven by one JSON config (`route.json`) that its own
//! `plan` command drafts from the board facts. It reads and writes boards
//! through KiCad's Python and never writes its input board.
//!
//! Synth drives it as a separate process over its CLI (its licence is the
//! same as Synth's, but the install is a venv with heavy dependencies, and
//! the run record must name the exact engine revision either way). The
//! crucial adapter work is pinning the drafted config down so the engine
//! cannot change the design Synth exported:
//!
//! - **No pin swaps** — pin swaps only happen for pins a config marks
//!   flexible, so the adapter removes every `flexible` group from the
//!   plan's parts and every `flexible` name from its buses (keeping the
//!   BGA escapes and bus routing those stages exist for), forces escapes
//!   off via-in-pad unless the policy approves it, then refuses a
//!   candidate whose `assign.json` reports any swap anyway;
//! - **No part moves** — `movable_refs` is set to a regex that matches
//!   nothing and the unblock/hotspot steps that move parts are off;
//! - **The fabrication via floor travels** — the plan's upstream-default
//!   via (0.2 mm drill) is replaced with the board profile's drill and
//!   annular ring before the run.
//!
//! Exit code zero is not success here either: pcb-router finishes with
//! whatever nets remain open reported in `report.md`. The candidate is
//! checked for existence here and connectivity is re-derived downstream
//! by the shared validation pipeline, never from its report.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use crate::contract::{RouteRequest, RouterEngine};
use crate::failure::{RouterFailure, RouterFailureReason, RouterStage};
use crate::freerouting::Candidate;
use crate::result::{RouteArtifacts, RouteStatistics, RouterProvenance};

/// The config file the adapter drafts beside its other work artifacts.
const CONFIG_NAME: &str = "route.json";

/// The board file pcb-router writes inside its output folder.
const ROUTED_NAME: &str = "routed.kicad_pcb";

/// The pin-swap map pcb-router writes; empty when nothing was swapped.
const ASSIGN_NAME: &str = "assign.json";

/// Plan-step budget cap: extraction and config drafting are seconds of
/// work, so the step never gets the whole route budget to itself.
const PLAN_BUDGET: Duration = Duration::from_secs(300);

/// The argv for the `plan` step: draft a starter config from the baseline.
#[must_use]
pub fn plan_args(request: &RouteRequest, config: &Path) -> Vec<String> {
    vec![
        "plan".to_string(),
        request.router_input_path().display().to_string(),
        "-o".to_string(),
        config.display().to_string(),
    ]
}

/// The argv for the `run` step.
#[must_use]
pub fn run_args(request: &RouteRequest, config: &Path) -> Vec<String> {
    vec![
        "run".to_string(),
        config.display().to_string(),
        "--jobs".to_string(),
        request.limits.max_threads.to_string(),
    ]
}

/// Pin a drafted `plan` config down to a topology-preserving run.
///
/// Pure over the parsed JSON so the pinning — the part that decides whether
/// this engine may touch the design at all — is assertable without a venv.
///
/// The planner's BGA escapes and buses are this engine's purpose, so they
/// are kept; only the swap machinery is removed: every part loses its
/// `flexible` pin groups, every bus loses its `flexible` group names, and
/// (unless the fabrication policy approves via-in-pad) escapes lose
/// via-in-pad at both the per-part and the top-level `fab` switch.
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn build_config(
    mut plan: serde_json::Value,
    board: &Path,
    project: Option<&Path>,
    out_dir: &Path,
    via_diameter_mm: f64,
    via_drill_mm: f64,
    kicad_python: &Path,
    kicad_cli: &str,
    finish_rounds: u32,
    allow_via_in_pad: bool,
) -> serde_json::Value {
    let Some(config) = plan.as_object_mut() else {
        return plan;
    };
    let put = |config: &mut serde_json::Map<String, serde_json::Value>,
               key: &str,
               value: serde_json::Value| {
        config.insert(key.to_string(), value);
    };
    put(
        config,
        "board",
        serde_json::Value::String(board.display().to_string()),
    );
    match project {
        Some(project) => put(
            config,
            "project",
            serde_json::Value::String(project.display().to_string()),
        ),
        None => {
            config.remove("project");
        }
    }
    put(
        config,
        "out",
        serde_json::Value::String(out_dir.display().to_string()),
    );
    put(
        config,
        "via",
        serde_json::json!([via_diameter_mm, via_drill_mm]),
    );
    put(
        config,
        "kicad_python",
        serde_json::Value::String(kicad_python.display().to_string()),
    );
    put(
        config,
        "kicad_cli",
        serde_json::Value::String(kicad_cli.to_string()),
    );
    // No pin may trade nets and no part may move, but the BGA escapes and
    // buses `plan` drafted are the engine's purpose and stay: strip only
    // the swap machinery (per-part flexible groups, per-bus flexible
    // names), force escapes off via-in-pad unless the policy approves it,
    // and give the unblock step an empty movable set.
    put(config, "movable_refs", serde_json::json!("$^"));
    if let Some(parts) = config
        .get_mut("parts")
        .and_then(serde_json::Value::as_object_mut)
    {
        for part in parts.values_mut() {
            let Some(part) = part.as_object_mut() else {
                continue;
            };
            part.remove("flexible");
            if !allow_via_in_pad
                && let Some(escape) = part
                    .get_mut("escape")
                    .and_then(serde_json::Value::as_object_mut)
            {
                escape.insert("via_in_pad".to_string(), serde_json::Value::Bool(false));
            }
        }
    }
    if let Some(buses) = config
        .get_mut("buses")
        .and_then(serde_json::Value::as_array_mut)
    {
        for bus in buses
            .iter_mut()
            .filter_map(serde_json::Value::as_object_mut)
        {
            bus.remove("flexible");
        }
    }
    if !allow_via_in_pad {
        let mut fab = config
            .get("fab")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        fab.insert("via_in_pad".to_string(), serde_json::Value::Bool(false));
        put(config, "fab", serde_json::Value::Object(fab));
    }
    put(
        config,
        "cleanup",
        serde_json::json!({ "duplicate_vias": false }),
    );
    let mut finish = config
        .get("finish")
        .and_then(serde_json::Value::as_object)
        .cloned()
        .unwrap_or_default();
    finish.insert("rounds".to_string(), serde_json::json!(finish_rounds));
    finish.insert("unblock".to_string(), serde_json::Value::Bool(false));
    finish.insert("hotspots".to_string(), serde_json::Value::Bool(false));
    put(config, "finish", serde_json::Value::Object(finish));
    plan
}

/// The via diameter/drill (mm) the run is pinned to: the profile floor,
/// or the engine's own defaults where the policy declares none.
fn via_mm(request: &RouteRequest) -> (f64, f64) {
    let policy = &request.policy;
    if policy.min_drill_diameter_nm > 0 && policy.min_annular_ring_nm > 0 {
        let drill_nm = policy.min_drill_diameter_nm;
        let diameter_nm = drill_nm + 2 * policy.min_annular_ring_nm;
        (
            synth_ir::Length(diameter_nm).to_mm(),
            synth_ir::Length(drill_nm).to_mm(),
        )
    } else {
        (0.35, 0.2)
    }
}

/// Run pcb-router over the request's baseline.
#[allow(clippy::too_many_lines)]
pub fn route(request: &RouteRequest) -> Result<Candidate, RouterFailure> {
    let engine = RouterEngine::PcbRouter;
    request.check_package_escapes(engine)?;
    // pcb-router's layer pins are netclass-shaped stage keys whose exact
    // matching this adapter has not verified; refusing keeps a pinned
    // board from being reported as routed without its pin honoured.
    if !request.net_layers.is_empty() {
        let nets = request
            .net_layers
            .iter()
            .map(|pin| pin.net.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Capability,
            RouterFailureReason::Unsupported,
            format!(
                "{engine} layer pins are not honoured by this adapter, and the request \
                 pins {nets}; use KiCadRoutingTools or drop the netclass `layers` constraint"
            ),
        ));
    }

    let bin = crate::capability::resolve_pcb_router(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Capability,
            RouterFailureReason::NotInstalled,
            "no pcb-router binary found; set SYNTH_PCB_ROUTER_BIN or pass \
             --pcb-router-binary (scripts/setup-routing-engines.sh installs the pinned venv)",
        )
    })?;
    let kicad_python =
        crate::capability::resolve_pcb_router_python(&request.tools).ok_or_else(|| {
            RouterFailure::for_stage(
                engine,
                RouterStage::Capability,
                RouterFailureReason::PythonMissing,
                "no Python interpreter found; pass --pcb-router-python pointing at \
                 KiCad's Python (it must import `pcbnew`)",
            )
        })?;

    let work = request.work_dir();
    std::fs::create_dir_all(&work).map_err(|error| {
        RouterFailure::io(
            engine,
            format!(
                "could not create the pcb-router work directory {}: {error}",
                work.display()
            ),
        )
    })?;
    let _ = std::fs::remove_file(request.candidate_path());
    if let Some(parent) = request.candidate_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let config_path = work.join(CONFIG_NAME);
    let out_dir = work.join("route-out");
    // The work directory persists across runs on this board, and the
    // routed board's existence below is treated as proof this invocation
    // produced it: clear the engine's output folder first so a stale
    // `routed.kicad_pcb` (or stale `assign.json`) from an earlier run can
    // never be copied and validated as this run's result.
    if out_dir.exists() {
        std::fs::remove_dir_all(&out_dir).map_err(|error| {
            RouterFailure::io(
                engine,
                format!(
                    "could not clear the previous pcb-router output at {}: {error}",
                    out_dir.display()
                ),
            )
        })?;
    }
    std::fs::create_dir_all(&out_dir).map_err(|error| {
        RouterFailure::io(
            engine,
            format!(
                "could not create the pcb-router output directory {}: {error}",
                out_dir.display()
            ),
        )
    })?;
    let (via_diameter_mm, via_drill_mm) = via_mm(request);
    let mut log = String::new();
    // One deadline across both subprocesses: planning time comes out of
    // the same wall clock the run gets, and the recorded duration is the
    // whole invocation's, plan included.
    let started = std::time::Instant::now();
    let plan_budget = request.limits.wall_clock.min(PLAN_BUDGET);
    draft_and_pin_config(
        request,
        engine,
        &bin,
        &kicad_python,
        &config_path,
        &out_dir,
        via_diameter_mm,
        via_drill_mm,
        plan_budget,
        &mut log,
    )?;

    let remaining = request.limits.wall_clock.saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Timeout,
            format!(
                "{engine} spent its {}s wall-clock budget planning and did not start \
                 routing; the baseline export at {} is preserved",
                request.limits.wall_clock.as_secs(),
                request.baseline_path().display()
            ),
        ));
    }
    let invocation = run_step(
        engine,
        &bin,
        &run_args(request, &config_path),
        remaining,
        request,
        &mut log,
    )?;
    let duration_ms = started.elapsed().as_millis() as u64;

    let log_path = request.session_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&log_path, &log);

    let routed = out_dir.join(ROUTED_NAME);
    if !routed.is_file() {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Import,
            RouterFailureReason::NoOutput,
            format!(
                "{engine} exited successfully but wrote no board at {}; the baseline \
                 export is preserved unchanged",
                routed.display()
            ),
        )
        .with_exit_code(invocation.exit_code));
    }

    // Pin swaps must be empty by construction (no flexible groups); if the
    // engine reports any anyway, the candidate is not the board Synth
    // exported and must not be validated as if it were.
    let assign_path = out_dir.join(ASSIGN_NAME);
    if let Ok(text) = std::fs::read_to_string(&assign_path)
        && let Ok(assign) = serde_json::from_str::<serde_json::Value>(&text)
        && assign.as_object().is_some_and(|map| {
            map.values().any(|v| {
                !v.is_null()
                    && v.as_array().is_none_or(|a| !a.is_empty())
                    && v.as_object().is_none_or(|o| !o.is_empty())
            })
        })
    {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Unsupported,
            format!(
                "pcb-router reported pin swaps in {} despite no flexible pin groups; \
                 refusing a candidate whose pad-to-net assignment differs from the baseline",
                assign_path.display()
            ),
        ));
    }

    std::fs::copy(&routed, request.candidate_path()).map_err(|error| {
        RouterFailure::io(
            engine,
            format!(
                "could not stage {} as the candidate {}: {error}",
                routed.display(),
                request.candidate_path().display()
            ),
        )
    })?;

    let mut settings = BTreeMap::new();
    settings.insert("jobs".to_string(), request.limits.max_threads.to_string());
    settings.insert(
        "finish_rounds".to_string(),
        request.pcb_router.finish_rounds.to_string(),
    );
    settings.insert("via_diameter_mm".to_string(), via_diameter_mm.to_string());
    settings.insert("via_drill_mm".to_string(), via_drill_mm.to_string());
    settings.insert(
        "wall_clock_secs".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
    );
    if invocation.output_truncated {
        settings.insert("output_truncated".to_string(), "true".to_string());
    }

    let board = std::fs::read_to_string(request.candidate_path())
        .ok()
        .and_then(|text| crate::pcb_read::PcbBoard::parse(&text).ok());
    let mut statistics = statistics_from(board.as_ref());
    if let Some(report) = read_assign(&assign_path) {
        statistics
            .engine_findings
            .insert("assign_json".to_string(), report);
    }

    Ok(Candidate {
        candidate_path: request.candidate_path(),
        artifacts: RouteArtifacts {
            baseline: request.baseline_path(),
            candidate: Some(request.candidate_path()),
            delivered: Some(request.board_path.clone()),
            session_log: Some(log_path),
            router_report: Some(request.router_report_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance: RouterProvenance {
            engine: engine.as_str().to_string(),
            engine_version: crate::capability::probe_version(&bin, &["--version"]),
            runtime_version: crate::capability::probe_version(&kicad_python, &["--version"]),
            profile: request.profile_name.clone(),
            command: invocation.command.clone(),
            settings,
            input_hash: request.input_hash.clone(),
            output_hash: String::new(),
            source_revision: request.source_revision.clone(),
            duration_ms,
        },
        statistics,
    })
}

/// Draft the starter config with `plan`, pin it down (see [`build_config`]),
/// and write it back for the run step.
#[allow(clippy::too_many_arguments)]
fn draft_and_pin_config(
    request: &RouteRequest,
    engine: RouterEngine,
    bin: &Path,
    kicad_python: &Path,
    config_path: &Path,
    out_dir: &Path,
    via_diameter_mm: f64,
    via_drill_mm: f64,
    plan_budget: Duration,
    log: &mut String,
) -> Result<(), RouterFailure> {
    run_step(
        engine,
        bin,
        &plan_args(request, config_path),
        plan_budget,
        request,
        log,
    )?;

    let plan_text = std::fs::read_to_string(config_path).map_err(|error| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::NoOutput,
            format!(
                "pcb-router plan wrote no config at {}: {error}",
                config_path.display()
            ),
        )
    })?;
    let plan: serde_json::Value = serde_json::from_str(&plan_text).map_err(|error| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::MalformedOutput,
            format!(
                "pcb-router plan wrote an unreadable config at {}: {error}",
                config_path.display()
            ),
        )
    })?;

    let baseline_project = request.baseline_project_path();
    let project = baseline_project
        .is_file()
        .then_some(baseline_project.as_path());
    let pinned = build_config(
        plan,
        &request.router_input_path(),
        project,
        out_dir,
        via_diameter_mm,
        via_drill_mm,
        kicad_python,
        &request.tools.kicad_cli_binary(),
        request.pcb_router.finish_rounds,
        request.policy.allow_via_in_pad,
    );
    let pinned_text = serde_json::to_string_pretty(&pinned).map_err(|error| {
        RouterFailure::io(
            engine,
            format!("could not serialise the pinned pcb-router config: {error}"),
        )
    })?;
    std::fs::write(config_path, pinned_text).map_err(|error| {
        RouterFailure::io(
            engine,
            format!(
                "could not write the pinned config to {}: {error}",
                config_path.display()
            ),
        )
    })
}

/// Run one pcb-router step, append its output to the session log being
/// assembled, and classify a non-completion the way every engine's is.
fn run_step(
    engine: RouterEngine,
    bin: &Path,
    args: &[String],
    budget: Duration,
    request: &RouteRequest,
    log: &mut String,
) -> Result<crate::process::Invocation, RouterFailure> {
    let invocation = crate::process::run(bin, args, budget, request.limits.max_output_bytes)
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
    log.push_str(&invocation.combined_output());
    check_outcome(&invocation, request)?;
    Ok(invocation)
}

/// Turn a bounded invocation into a failure, or `Ok(())` when it ran.
fn check_outcome(
    invocation: &crate::process::Invocation,
    request: &RouteRequest,
) -> Result<(), RouterFailure> {
    let engine = RouterEngine::PcbRouter;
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
            "the pcb-router run was cancelled before it finished",
        ));
    }
    if invocation.exit_code != Some(0) {
        let output = invocation.combined_output();
        if output.contains("No module named 'pcbnew'")
            || output.contains("No module named \"pcbnew\"")
            || output.contains("KiCad python not found")
            || output.contains("cannot import pcbnew")
        {
            return Err(RouterFailure::for_stage(
                engine,
                RouterStage::Route,
                RouterFailureReason::PythonBindingsMissing,
                "pcb-router's board scripts need KiCad's `pcbnew` module, which the \
                 configured KiCad Python does not have; set SYNTH_PCB_ROUTER_PYTHON to \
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
                "pcb-router {}: {}",
                invocation
                    .exit_code
                    .map_or_else(|| "was terminated".to_string(), |c| format!("exited {c}")),
                crate::freerouting::first_line(&output)
            ),
        )
        .with_exit_code(invocation.exit_code));
    }
    Ok(())
}

/// The assign map as a one-line provenance string, when the engine wrote one.
fn read_assign(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(value.to_string())
}

/// Copper counts from the board pcb-router actually wrote.
fn statistics_from(board: Option<&crate::pcb_read::PcbBoard>) -> RouteStatistics {
    let mut statistics = RouteStatistics::default();
    if let Some(board) = board {
        statistics.segments = board.segments.len();
        statistics.vias = board.vias.len();
        statistics.wire_length_mm = board.wire_length_mm();
    }
    statistics
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::RouterLimits;

    fn request() -> RouteRequest {
        let mut request = RouteRequest::new(
            Path::new("/tmp/out/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::PcbRouter,
        );
        request.stem = "demo".to_string();
        request.limits = RouterLimits::default();
        request
    }

    #[test]
    fn the_pinned_config_cannot_swap_pins_or_move_parts() {
        // A plan that drafted flexible groups keeps its BGA escapes and
        // bus routing — those stages are the engine's purpose — but every
        // swap mechanism is removed, and escapes lose via-in-pad when the
        // policy does not approve it.
        let plan = serde_json::json!({
            "board": "relative.kicad_pcb",
            "layers": {"signal": ["F.Cu", "B.Cu"], "bus": []},
            "via": [0.35, 0.2],
            "parts": {
                "U1": {
                    "escape": {"via_in_pad": true, "dogbone": "diag"},
                    "flexible": [{"name": "bank0", "pins": "^IO_.*$"}]
                },
                "U2": {"escape": {"via_in_pad": false, "dogbone": "diag"}}
            },
            "buses": [{"name": "adc", "between": ["U1", "U2"], "flexible": ["bank0"]}],
            "fanout": "auto",
            "finish": {"rounds": 3}
        });
        let pinned = build_config(
            plan,
            Path::new("/tmp/out/demo.synth.kicad_pcb"),
            Some(Path::new("/tmp/out/demo.synth.kicad_pro")),
            Path::new("/tmp/out/demo.pcbrouter.work/route-out"),
            0.56,
            0.3,
            Path::new("/usr/bin/python3"),
            "kicad-cli",
            3,
            false,
        );
        assert_eq!(pinned["board"], "/tmp/out/demo.synth.kicad_pcb");
        assert_eq!(pinned["project"], "/tmp/out/demo.synth.kicad_pro");
        assert_eq!(pinned["via"], serde_json::json!([0.56, 0.3]));
        assert_eq!(pinned["movable_refs"], "$^");
        // Escapes and the bus survive pinning; the swap machinery does not.
        assert_eq!(pinned["parts"]["U1"]["escape"]["dogbone"], "diag");
        assert_eq!(pinned["parts"]["U1"]["escape"]["via_in_pad"], false);
        assert!(pinned["parts"]["U1"].get("flexible").is_none(), "{pinned}");
        assert_eq!(pinned["parts"]["U2"]["escape"]["dogbone"], "diag");
        assert_eq!(
            pinned["buses"][0]["between"],
            serde_json::json!(["U1", "U2"])
        );
        assert!(pinned["buses"][0].get("flexible").is_none(), "{pinned}");
        assert_eq!(pinned["fab"]["via_in_pad"], false);
        assert_eq!(pinned["cleanup"]["duplicate_vias"], false);
        assert_eq!(pinned["finish"]["rounds"], 3);
        assert_eq!(pinned["finish"]["unblock"], false);
        assert_eq!(pinned["finish"]["hotspots"], false);
        assert_eq!(pinned["kicad_python"], "/usr/bin/python3");
        assert_eq!(pinned["kicad_cli"], "kicad-cli");
        // The plan's own layer decision (planes excluded) survives pinning.
        assert_eq!(
            pinned["layers"]["signal"],
            serde_json::json!(["F.Cu", "B.Cu"])
        );
    }

    #[test]
    fn a_plan_without_a_project_drops_the_key_rather_than_inventing_one() {
        let pinned = build_config(
            serde_json::json!({"board": "b.kicad_pcb", "project": "b.kicad_pro"}),
            Path::new("/tmp/b.kicad_pcb"),
            None,
            Path::new("/tmp/out"),
            0.56,
            0.3,
            Path::new("/usr/bin/python3"),
            "kicad-cli",
            2,
            true,
        );
        assert!(pinned.get("project").is_none(), "{pinned}");
        assert_eq!(pinned["finish"]["rounds"], 2);
        // An approved via-in-pad policy leaves the fab switch untouched.
        assert!(pinned.get("fab").is_none(), "{pinned}");
    }

    #[test]
    fn the_run_command_carries_the_shared_limits_not_the_plan() {
        let args = run_args(&request(), Path::new("/tmp/out/route.json"));
        assert_eq!(args[0], "run");
        assert!(args[1].ends_with("route.json"), "{args:?}");
        assert!(
            args[2..].windows(2).any(|w| w == ["--jobs", "4"]),
            "{args:?}"
        );
        let plan = plan_args(&request(), Path::new("/tmp/out/route.json"));
        assert_eq!(plan[0], "plan");
        assert!(
            plan[1].ends_with("demo.synth.kicad_pcb"),
            "plan reads the baseline, never the delivery path: {plan:?}"
        );
    }

    #[test]
    fn via_mm_comes_from_the_policy_floor() {
        let request = request();
        let (diameter, drill) = via_mm(&request);
        // JLC standard floor: 0.3 mm drill + 2 x 0.13 mm annular ring.
        assert!((drill - 0.3).abs() < 1e-9, "drill {drill}");
        assert!((diameter - 0.56).abs() < 1e-9, "diameter {diameter}");
    }

    #[test]
    fn a_layer_pinned_request_is_unsupported_not_routed() {
        let mut request = request();
        request.net_layers = vec![crate::contract::NetLayers {
            net: "CLK".to_string(),
            layers: vec!["F.Cu".to_string()],
        }];
        let failure = route(&request).expect_err("a layer pin must be refused");
        assert_eq!(failure.reason, RouterFailureReason::Unsupported);
        assert!(failure.detail.contains("CLK"), "{}", failure.detail);
    }
}
