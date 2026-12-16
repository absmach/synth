// SPDX-License-Identifier: Apache-2.0

//! The Trouting adapter.
//!
//! Trouting is a Python autorouter (MIT) that reads a placed `.kicad_pcb`
//! through KiCad's `pcbnew` bindings, routes every net at once with a
//! negotiated-congestion (PathFinder) portfolio, and writes the tracks back
//! into a `.kicad_pcb` — no Specctra DSN/SES round trip. It is an external
//! checkout with its own Python environment, like KiCadRoutingTools, and is
//! never invoked implicitly: an absent checkout is a capability error.
//!
//! Three details carry the weight:
//!
//! - **The router reads the baseline, not the delivery path.** Trouting is
//!   handed the preserved `<stem>.synth.kicad_pcb` and writes with `-o` to
//!   the candidate path, so a failed run cannot consume the only copy of the
//!   un-routed export.
//! - **Exit code zero is not success.** Trouting exits `0` with a best-effort
//!   board even when nets remain unrouted; the candidate is checked for
//!   actually existing here, and connectivity is re-derived downstream by
//!   the shared validation pipeline, never from Trouting's own report.
//! - **The wall clock is Trouting's own.** `--max-minutes` bounds its search
//!   portfolio; the adapter's process budget bounds the whole invocation,
//!   so a hung search is terminated either way.

use std::collections::BTreeMap;
use std::path::Path;

use crate::contract::{RouteRequest, RouterEngine};
use crate::failure::{RouterFailure, RouterFailureReason, RouterStage};
use crate::freerouting::Candidate;
use crate::result::{RouteArtifacts, RouteStatistics, RouterProvenance};

/// Trouting's command-line entry point inside its checkout.
pub const ENTRYPOINT: &str = crate::capability::TROUTING_ENTRYPOINT;

/// Build the command line for a Trouting run, minus the interpreter.
///
/// Pure so the argv — including that the shared wall-clock and thread limits
/// reach the engine as its own `--max-minutes`/`--jobs` — is assertable
/// without a checkout. The board's `.kicad_pro`/`.kicad_dru` sit beside the
/// baseline (the preserved export), which is where Trouting reads the net
/// classes and custom rules from.
#[must_use]
pub fn build_command(request: &RouteRequest, script: &Path) -> Vec<String> {
    let options = &request.trouting;
    let minutes = request.limits.wall_clock.as_secs_f64() / 60.0;
    let mut args = vec![
        script.display().to_string(),
        request.router_input_path().display().to_string(),
        "-o".to_string(),
        request.candidate_path().display().to_string(),
        "--max-minutes".to_string(),
        format!("{minutes:.4}"),
        "--jobs".to_string(),
        request.limits.max_threads.to_string(),
    ];
    if !options.suggest {
        // The suggestion search re-routes the board body to find a part to
        // move; Synth owns placement and validates the candidate against the
        // placement it exported, so the advice is cost without a consumer.
        args.push("--no-suggest".to_string());
    }
    if let Some(cost) = options.plane_cost {
        args.push("--plane-cost".to_string());
        args.push(format!("{cost}"));
    }
    if let Some(tries) = options.tries {
        args.push("--tries".to_string());
        args.push(tries.to_string());
    }
    args
}

/// Run Trouting over the request's baseline.
#[allow(clippy::too_many_lines)]
pub fn route(request: &RouteRequest) -> Result<Candidate, RouterFailure> {
    let engine = RouterEngine::Trouting;
    request.check_package_escapes(engine)?;
    // Trouting reads the board's own rules but exposes no net-to-layer pin,
    // so a pinned board would be routed without the guarantee its design
    // declared. Refuse, as the Specctra engines do, rather than report a
    // route the pin never governed.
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
                "{engine} cannot pin nets to copper layers, and the request pins {nets}; \
                 use KiCadRoutingTools or drop the netclass `layers` constraint"
            ),
        ));
    }

    let repo = crate::capability::resolve_trouting_repo(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Capability,
            RouterFailureReason::CheckoutMissing,
            "no Trouting checkout configured; pass --trouting-repo or set \
             SYNTH_TROUTING_REPO (scripts/setup-routing-engines.sh installs one)",
        )
    })?;
    let script = repo.join(ENTRYPOINT);
    if !script.is_file() {
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Capability,
            RouterFailureReason::CheckoutMissing,
            format!(
                "{} is not a Trouting checkout: {ENTRYPOINT} is missing",
                repo.display()
            ),
        ));
    }
    let python = crate::capability::resolve_trouting_python(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            engine,
            RouterStage::Capability,
            RouterFailureReason::PythonMissing,
            "no Python interpreter found; pass --trouting-python pointing at a Python \
             that can import KiCad's `pcbnew`",
        )
    })?;

    let _ = std::fs::remove_file(request.candidate_path());
    if let Some(parent) = request.candidate_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }

    let options = &request.trouting;
    let mut settings = BTreeMap::new();
    settings.insert(
        "max_minutes".to_string(),
        format!("{:.4}", request.limits.wall_clock.as_secs_f64() / 60.0),
    );
    settings.insert("jobs".to_string(), request.limits.max_threads.to_string());
    settings.insert("suggest".to_string(), options.suggest.to_string());
    if let Some(cost) = options.plane_cost {
        settings.insert("plane_cost".to_string(), cost.to_string());
    }
    if let Some(tries) = options.tries {
        settings.insert("tries".to_string(), tries.to_string());
    }
    settings.insert(
        "wall_clock_secs".to_string(),
        request.limits.wall_clock.as_secs().to_string(),
    );

    let argv = build_command(request, &script);
    let start = std::time::Instant::now();
    let invocation = crate::process::run(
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

    let log_path = request.session_log_path();
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&log_path, invocation.combined_output());

    let provenance = RouterProvenance {
        engine: engine.as_str().to_string(),
        engine_version: Some(crate::capability::checkout_commit(&repo)),
        runtime_version: crate::capability::probe_version(&python, &["--version"]),
        profile: request.profile_name.clone(),
        command: invocation.command.clone(),
        settings,
        input_hash: request.input_hash.clone(),
        output_hash: String::new(),
        source_revision: request.source_revision.clone(),
        duration_ms,
    };

    check_outcome(&invocation, request)?;

    // Trouting writes its best-effort board even when nets remain open, so
    // an exit-clean run with no board is the one silent failure to refuse.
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
            router_report: Some(request.router_report_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance,
        statistics: statistics_from(board.as_ref()),
    })
}

/// Turn a bounded invocation into a failure, or `Ok(())` when it ran.
///
/// Timeout and cancellation mean the same thing as for every other engine.
/// A missing `pcbnew` is a configuration problem — Trouting needs KiCad's
/// own Python, which the first `python3` on `PATH` usually is not — so it is
/// named as one rather than presented as an engine crash.
fn check_outcome(
    invocation: &crate::process::Invocation,
    request: &RouteRequest,
) -> Result<(), RouterFailure> {
    let engine = RouterEngine::Trouting;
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
            "the trouting run was cancelled before it finished",
        ));
    }
    if invocation.exit_code != Some(0) {
        let output = invocation.combined_output();
        if output.contains("No module named 'pcbnew'")
            || output.contains("No module named \"pcbnew\"")
            || output.contains("can't find KiCad's Python")
        {
            return Err(RouterFailure::for_stage(
                engine,
                RouterStage::Route,
                RouterFailureReason::PythonBindingsMissing,
                "trouting.py needs KiCad's `pcbnew` module, which the interpreter on \
                 PATH does not have; set SYNTH_TROUTING_PYTHON to KiCad's own Python"
                    .to_string(),
            )
            .with_exit_code(invocation.exit_code));
        }
        return Err(RouterFailure::for_stage(
            engine,
            RouterStage::Route,
            RouterFailureReason::Crashed,
            format!(
                "trouting.py {}: {}",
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

/// Copper counts from the board Trouting actually wrote.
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
    use crate::contract::{RouterLimits, TroutingOptions};

    fn request() -> RouteRequest {
        let mut request = RouteRequest::new(
            Path::new("/tmp/out/demo.kicad_pcb"),
            Path::new("/tmp/out"),
            RouterEngine::Trouting,
        );
        request.stem = "demo".to_string();
        request.limits = RouterLimits::default();
        request
    }

    #[test]
    fn the_command_carries_the_baseline_the_candidate_and_the_limits() {
        let args = build_command(&request(), Path::new("/opt/trouting/trouting.py"));
        assert_eq!(args[0], "/opt/trouting/trouting.py");
        assert!(
            args[1].ends_with("demo.synth.kicad_pcb"),
            "the router reads the baseline, never the delivery path: {args:?}"
        );
        let joined = args.join(" ");
        assert!(
            joined.contains("-o /tmp/out/demo.trouting.kicad_pcb"),
            "{joined}"
        );
        assert!(joined.contains("--jobs 4"), "{joined}");
        assert!(joined.contains("--max-minutes 20.0000"), "{joined}");
        assert!(joined.contains("--no-suggest"), "{joined}");
    }

    #[test]
    fn portfolio_knobs_travel_only_when_set() {
        let mut request = request();
        request.trouting = TroutingOptions {
            plane_cost: Some(1000.0),
            tries: Some(3),
            suggest: true,
        };
        let joined = build_command(&request, Path::new("/opt/trouting/trouting.py")).join(" ");
        assert!(joined.contains("--plane-cost 1000"), "{joined}");
        assert!(joined.contains("--tries 3"), "{joined}");
        assert!(!joined.contains("--no-suggest"), "{joined}");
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

    #[test]
    fn a_missing_pcbnew_is_a_configuration_problem_not_a_crash() {
        let invocation = crate::process::Invocation {
            command: Vec::new(),
            stdout: String::new(),
            stderr: "ModuleNotFoundError: No module named 'pcbnew'\n".to_string(),
            exit_code: Some(1),
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            cwd: std::path::PathBuf::from("/tmp"),
        };
        let failure = check_outcome(&invocation, &request()).expect_err("a missing module");
        assert_eq!(failure.reason, RouterFailureReason::PythonBindingsMissing);
        assert!(
            failure.remediation.contains("SYNTH_TROUTING_PYTHON"),
            "the fix must be stated: {failure:?}"
        );
    }
}
