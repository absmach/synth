// SPDX-License-Identifier: Apache-2.0

//! Tau takes the preserved KiCad project and the compiler's routing rules.
//! Keep its verified project separate from the candidate Synth may repair.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::capability::{probe_version, which};
use crate::freerouting::Candidate;
use crate::result::RouteArtifacts;
use crate::{
    RouteRequest, RouteStatistics, RouterCapability, RouterEngine, RouterFailure,
    RouterFailureReason as Reason, RouterProvenance, RouterStage, ToolPaths,
};

const ENGINE: RouterEngine = RouterEngine::Tau;
const PITCH_NM: i64 = 235_000;
const RETRY_PITCH_NM: i64 = 228_000;
const REPAIR_ROUNDS: u32 = 16;

fn binary(tools: &ToolPaths) -> Option<PathBuf> {
    match &tools.tau_bin {
        Some(path) => path.is_file().then(|| path.clone()),
        None => which("tau"),
    }
}

pub(crate) fn capability(tools: &ToolPaths) -> RouterCapability {
    let Some(version) = binary(tools)
        .and_then(|path| probe_version(&path, &["--version"]))
        .filter(|v| v.starts_with("tau "))
    else {
        return RouterCapability::unavailable(
            ENGINE,
            Reason::NotInstalled,
            "optional engine not installed: no usable Tau CLI found, set SYNTH_TAU_BIN or pass \
             --tau-binary",
        );
    };
    // Tau itself invokes kicad-cli by name for refill and reopen.
    let Some(runtime) = which("kicad-cli")
        .and_then(|path| probe_version(&path, &["version"]))
        .filter(|v| v.starts_with("10.0."))
    else {
        return RouterCapability::unavailable(
            ENGINE,
            Reason::NotInstalled,
            "optional engine: Tau needs KiCad 10.0.x kicad-cli on PATH",
        );
    };
    RouterCapability::available(ENGINE, Some(version), Some(runtime))
}

fn unsupported(detail: &str) -> RouterFailure {
    RouterFailure::for_stage(ENGINE, RouterStage::Capability, Reason::Unsupported, detail)
}

fn io(error: impl std::fmt::Display) -> RouterFailure {
    RouterFailure::io(ENGINE, format!("Tau project I/O failed: {error}"))
}

fn policy(request: &RouteRequest, planes: &[String]) -> Result<Value, RouterFailure> {
    let rules = request
        .routing_rules
        .as_ref()
        .ok_or_else(|| unsupported("Tau requires routing rules from a compiled Synth design"))?;
    if !synth_geometry::valid_copper_count(rules.layers)
        || rules
            .nets
            .values()
            .filter(|n| n.role == synth_drc::ReturnViaRole::Ground)
            .count()
            != 1
    {
        return Err(unsupported(
            "Tau requires an even copper layer count from 2 to 32 and one ground net",
        ));
    }
    if let Some(escape) = request.escapes.first() {
        return Err(unsupported(&format!(
            "Tau cannot honour the package escape request for {}",
            escape.refdes
        ))
        .with_remediation("select a router that supports the requested package escape method"));
    }
    // Tau reports one pair skew and one A/B orientation set, so a second
    // reversible pair could never be verified after a complete route.
    if rules.planar_usb.len() > 1 {
        return Err(unsupported(
            "Tau verifies one reversible USB pair; this board declares more",
        ));
    }
    let mut rules = rules.clone();
    let mut seen = std::collections::BTreeSet::new();
    for pin in &request.net_layers {
        let rule = rules
            .nets
            .get_mut(&pin.net)
            .ok_or_else(|| unsupported("Tau layer pin names an unknown net"))?;
        if pin.layers.is_empty()
            || !seen.insert(&pin.net)
            || (!rule.track_layers.is_empty() && rule.track_layers != pin.layers)
        {
            return Err(unsupported("empty, duplicate or conflicting Tau layer pin"));
        }
        rule.track_layers.clone_from(&pin.layers);
    }
    let floor = &request.policy;
    let profile = request.fabrication_profile(rules.layers);
    let mut layers = vec!["F.Cu".to_string()];
    layers.extend((1..rules.layers - 1).map(|i| format!("In{i}.Cu")));
    layers.push("B.Cu".to_string());
    let signal: Vec<_> = layers.iter().filter(|l| !planes.contains(l)).collect();
    if signal.is_empty() {
        return Err(unsupported("Tau requires a signal layer"));
    }
    for net in rules.nets.values() {
        let pins = &net.track_layers;
        if !pins.is_empty()
            && (pins.iter().any(|p| !layers.contains(p))
                || !pins.iter().any(|p| signal.contains(&p))
                || pins.iter().collect::<std::collections::BTreeSet<_>>().len() != pins.len())
        {
            return Err(unsupported(
                "invalid Tau layer pin or pin confined to planes",
            ));
        }
    }
    // KiCad sidecars can only tighten these floors. Synth has no separate
    // hole-to-hole setting, so use a conservative 0.25 mm routing gap.
    let max_width = rules
        .nets
        .values()
        .flat_map(|net| [net.trace_width_nm, net.ampacity_width_nm])
        .flatten()
        .max()
        .unwrap_or_default()
        .max(floor.min_track_width_nm)
        .max(1_000_000);
    let mut config = json!({
        "process": {
            "min_width": floor.min_track_width_nm, "clearance": floor.min_clearance_nm,
            "edge": floor.min_copper_to_edge_nm, "min_drill": floor.min_drill_diameter_nm,
            "ring": floor.min_annular_ring_nm, "hole_gap": 250_000,
            "hole_copper": profile.min_drill_to_copper_nm,
            "npth_clearance": profile.min_drill_to_copper_nm,
            // DFM grades the gap to a via land even on the pad's own net.
            "via_pad_clearance": profile.min_pad_to_pad_nm
        },
        "class": {
            "min_width": floor.min_track_width_nm, "max_width": max_width,
            "clearance": floor.min_clearance_nm, "track_layers": signal, "vias": true,
            "fixed_tracks": {"max_width": max_width.max(2_000_000), "track_layers": signal}
        },
        "editable": rules.nets.keys().collect::<Vec<_>>(),
        "synth_rules": rules
    });
    apply_hdi_rules(&mut config, request, &profile, rules.layers)?;
    Ok(config)
}

fn apply_hdi_rules(
    config: &mut Value,
    request: &RouteRequest,
    profile: &synth_drc::ManufacturerProfile,
    layers: u32,
) -> Result<(), RouterFailure> {
    if profile.name == "jlc-hdi" {
        // KiCad 10.0.8 enforces 0.10 mm on ordinary drills even when
        // the HDI profile writes a 0.075 mm ring. Tau shares the ring
        // floor across drill families, so use the stricter floor here.
        config["process"]["ring"] = json!(request.policy.min_annular_ring_nm.max(100_000));
    }
    if let Some(grant) = &request.tau_span_vias {
        if profile.name != "jlc-hdi"
            || !profile.supported_layers.contains(&layers)
            || !(1..=64).contains(&grant.types.len())
        {
            return Err(unsupported(
                "Tau span vias require 1 to 64 explicit types on a supported jlc-hdi stack",
            ));
        }
        // Tau checks the exact family, layer order, dimensions and KiCad
        // project floors. Keep the profile's laser minima independent.
        for via in &grant.types {
            if via.kind == crate::contract::TauDrillKind::Micro
                && (via.span.drill < profile.microvia_drill_nm
                    || via.span.diameter < profile.microvia_diameter_nm)
            {
                return Err(unsupported("microvia below profile minima"));
            }
        }
        config["span_vias"] = json!(grant);
    }
    Ok(())
}

// Use the very same transformed strokes and filled areas as native DFM.
// A through hole reaches ink on either face. Text has no measured strokes.
fn via_silk(board: &crate::pcb_read::PcbBoard, gap: i64) -> Option<Value> {
    if gap <= 0 {
        return None;
    }
    let mut strokes = Vec::new();
    let mut fills = Vec::new();
    for shape in board.silk_shapes() {
        for (a, b) in &shape.strokes {
            strokes.push(([a.x_nm, a.y_nm], [b.x_nm, b.y_nm], shape.width_nm));
        }
        if !shape.fill.is_empty() {
            fills.push(
                shape
                    .fill
                    .iter()
                    .map(|p| [p.x_nm, p.y_nm])
                    .collect::<Vec<_>>(),
            );
        }
    }
    (!strokes.is_empty() || !fills.is_empty()).then(|| {
        json!({
            "gap_nm":gap,"strokes":strokes,"fills":fills
        })
    })
}

fn project_policy(request: &RouteRequest) -> Result<(Value, bool), RouterFailure> {
    let source = fs::read_to_string(request.baseline_path()).map_err(io)?;
    let board = crate::pcb_read::PcbBoard::parse(&source)
        .map_err(|e| unsupported(&format!("cannot read Tau baseline: {e}")))?;
    let mut config = policy(request, &board.plane_layers)?;
    let count = request
        .routing_rules
        .as_ref()
        .ok_or_else(|| unsupported("missing routing rules"))?
        .layers;
    let layers = board.copper_layers();
    if layers.len() != count as usize
        || layers.first().is_none_or(|l| l != "F.Cu")
        || layers.last().is_none_or(|l| l != "B.Cu")
        || (1..layers.len() - 1).any(|i| layers[i] != format!("In{i}.Cu"))
    {
        return Err(unsupported(
            "Tau baseline copper stack differs from compiled layers",
        ));
    }
    let profile = request.fabrication_profile(count);
    if let Some(silk) = via_silk(&board, profile.min_silk_to_hole_nm) {
        config["process"]["via_silk"] = silk;
    }
    let repour = board
        .zones
        .iter()
        .any(|zone| zone.keepout.is_empty() && zone.filled);
    Ok((config, repour))
}

fn check_result(run: &crate::process::Invocation) -> Result<Value, RouterFailure> {
    let fail = |reason, message: String| {
        RouterFailure::for_stage(ENGINE, RouterStage::Route, reason, message)
            .with_exit_code(run.exit_code)
    };
    if run.timed_out {
        return Err(fail(
            Reason::Timeout,
            "Tau exceeded its wall-clock budget".into(),
        ));
    }
    if run.cancelled {
        return Err(fail(Reason::Cancelled, "Tau was cancelled".into()));
    }
    let parsed = serde_json::from_str::<Value>(&run.stdout);
    if !run.succeeded() {
        let detail = match &parsed {
            Ok(report) if run.exit_code == Some(3) => format!(
                "{} open connections, stop reason {}",
                report["verification"]["opens"], report["stop_reason"]
            ),
            _ => crate::freerouting::first_line(&run.combined_output())
                .chars()
                .take(500)
                .collect(),
        };
        let reason = match run.exit_code {
            Some(2 | 5) => Reason::Unsupported,
            Some(3 | 4) => Reason::Rejected,
            _ => Reason::Crashed,
        };
        return Err(fail(reason, format!("Tau failed: {detail}")));
    }
    let report =
        parsed.map_err(|e| fail(Reason::MalformedOutput, format!("invalid Tau report: {e}")))?;
    if run.output_truncated
        || report["status"] != "complete_verified"
        || report["saved"] != true
        || report["scope_complete"] != true
        || report["verification"]["opens"] != 0
        || report["reopened"]["opens"] != 0
        || report["synth_returns"]["code"] != "W-SYNTH-DRC-016"
        || !report["synth_returns"]["warnings"].is_array()
    {
        return Err(fail(
            Reason::MalformedOutput,
            "Tau did not confirm a complete, verified and reopened project".into(),
        ));
    }
    Ok(report)
}

// A legacy router can claim completion without measuring the compiled
// paths. Require both orientations and the independent whole-net budget.
fn check_usb(report: &Value, pair: &crate::contract::PlanarUsb) -> Result<(), RouterFailure> {
    let net = &report["pair_skew"];
    let signals = &report["signals"];
    let within = |v: &Value, limit: i64| v.as_i64().is_some_and(|n| (0..=limit).contains(&n));
    if net["passed"] != true
        || net["positive"] != pair.legs[0].net
        || net["negative"] != pair.legs[1].net
        || net["max_skew_nm"] != pair.max_skew_nm
        || !within(&net["skew_nm"], pair.max_skew_nm)
        || signals["passed"] != true
        || !["USB_A", "USB_B"].iter().all(|&id| {
            let path = &signals["pairs"][id];
            path["skew"]["max_skew_nm"] == pair.max_skew_nm
                && path["max_uncoupled_nm"] == pair.max_uncoupled_nm
                && within(&path["skew"]["skew_nm"], pair.max_skew_nm)
                && within(&path["positive_uncoupled_nm"], pair.max_uncoupled_nm)
                && within(&path["negative_uncoupled_nm"], pair.max_uncoupled_nm)
        })
    {
        return Err(RouterFailure::for_stage(
            ENGINE,
            RouterStage::Route,
            Reason::MalformedOutput,
            "Tau did not verify both USB orientations and net skew",
        ));
    }
    Ok(())
}

// A different grid may close an open or avoid cutting a poured connection.
// Never retry a timeout, cancellation, malformed success or unrelated error.
fn retry_pitch(layers: u32, hdi: bool, run: &crate::process::Invocation) -> Option<i64> {
    if run.timed_out || run.cancelled || run.output_truncated {
        return None;
    }
    match run.exit_code {
        Some(3) => {
            let report: Value = serde_json::from_str(&run.stdout).ok()?;
            if !(report["status"] == "partial_legal"
                && report["saved"] == false
                && report["scope_complete"] == false
                && report["verification"]["opens"]
                    .as_u64()
                    .is_some_and(|n| n > 0))
            {
                return None;
            }
            // On deep and HDI boards a finer grid can exhaust the same budget again.
            // A geometrically blocked branch still benefits from finer access.
            Some(
                if (layers > 8 || hdi) && report["stop_reason"] == "work_budget" {
                    250_000
                } else {
                    RETRY_PITCH_NM
                },
            )
        }
        Some(4) if run.stdout.trim().is_empty() => {
            let error: Value = serde_json::from_str(&run.stderr).ok()?;
            (error["exit"] == 4
                && error["error"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("refill disconnected existing terminals on ")))
            .then_some(RETRY_PITCH_NM)
        }
        _ => None,
    }
}

fn arguments(
    baseline: &Path,
    config: &Path,
    output: &Path,
    repour: bool,
    rounds: u32,
    pitch: i64,
) -> Vec<String> {
    let mut args = vec![
        "route-project".into(),
        baseline.display().to_string(),
        "--policy".into(),
        config.display().to_string(),
        "--output".into(),
        output.display().to_string(),
        "--pitch-nm".into(),
        pitch.to_string(),
        "--adaptive".into(),
        "--repair-rounds".into(),
        rounds.to_string(),
        "--optimize".into(),
    ];
    if repour {
        args.push("--repour".into());
    }
    args
}

fn search(
    request: &RouteRequest,
    bin: &Path,
    config: &Path,
    output: &Path,
    repour: bool,
    start: std::time::Instant,
) -> Result<(crate::process::Invocation, Follow, i64, u32), RouterFailure> {
    use std::fmt::Write as _;
    let baseline = request.baseline_path();
    let mut rounds = REPAIR_ROUNDS.min(request.limits.max_passes);
    let mut pitch = PITCH_NM;
    let rounds_left = request.limits.max_passes - rounds;
    let mut history = String::new();
    let (run, followed) = loop {
        let args = arguments(&baseline, config, output, repour, rounds, pitch);
        let budget = request.limits.wall_clock.saturating_sub(start.elapsed());
        if budget.is_zero() {
            return Err(RouterFailure::for_stage(
                ENGINE,
                RouterStage::Route,
                Reason::Timeout,
                "Tau exhausted the shared routing budget",
            ));
        }
        let (run, followed) = follow(request, bin, args, &request.work_dir(), budget)?;
        let _ = writeln!(
            history,
            "pitch_nm={pitch} repair_rounds={rounds}\n{}",
            run.combined_output()
        );
        fs::write(request.session_log_path(), &history).map_err(io)?;
        // Both searches start from the preserved export with the same
        // process limits. A failed trial must never leave a board to import.
        if pitch != PITCH_NM || rounds_left == 0 || output.try_exists().map_err(io)? {
            break (run, followed);
        }
        let layers = request
            .routing_rules
            .as_ref()
            .map_or(2, |rules| rules.layers);
        let hdi = request.profile_name.eq_ignore_ascii_case("jlc-hdi");
        let Some(next) = retry_pitch(layers, hdi, &run) else {
            break (run, followed);
        };
        pitch = next;
        rounds = rounds_left.min(REPAIR_ROUNDS);
    };
    Ok((run, followed, pitch, rounds))
}

/// How long `tau autoroute` may take at most: two thirds of the budget. It
/// is a ceiling and not a plan. Tau ends by itself once nothing is shared,
/// and [`Follow`] ends a search that is stuck, so a small board spends a
/// small part of it. Tau holds its own repairs and checks within the limit;
/// the last third is for what Synth does with the board afterwards.
///
/// It was a third, of which Tau gives its rounds three fifths. A twelve-layer
/// board with a 784-ball part got four rounds of three minutes out of an
/// hour, and was cut off with the count of shared cells still falling by a
/// third each round.
fn search_secs(budget: std::time::Duration) -> u64 {
    (budget.as_secs() * 2 / 3).max(1)
}

/// The measured USB pair, and a board with no through vias, exist only in
/// `tau route-project`.
fn needs_project(request: &RouteRequest) -> bool {
    request.tau_span_vias.as_ref().is_some_and(|v| !v.through)
        || request
            .routing_rules
            .as_ref()
            .is_some_and(|rules| !rules.planar_usb.is_empty())
}

/// The decisions the request carries, as the plan `tau autoroute` takes.
/// Tau refuses a name the board lacks, so advice from an earlier revision
/// of the design is dropped here.
#[allow(clippy::cast_precision_loss)]
fn plan(request: &RouteRequest, nets: &std::collections::BTreeSet<&str>) -> Value {
    let first: Vec<&String> = request
        .routing_order
        .iter()
        .filter(|net| nets.contains(net.as_str()))
        .collect();
    let layers: BTreeMap<&String, &Vec<String>> = request
        .net_layers
        .iter()
        .filter(|pin| nets.contains(pin.net.as_str()))
        .map(|pin| (&pin.net, &pin.layers))
        .collect();
    // Synth rejects a via in any pad unless the design approves it, so Tau
    // must not use even the large pad under a chip.
    let under: Vec<&String> = request
        .escapes
        .iter()
        .filter(|e| !request.escapes_off.contains(&e.refdes))
        .map(|e| &e.refdes)
        .collect();
    // The vias the fabricator makes between some layers only.
    let vias: Vec<Value> = request
        .tau_span_vias
        .iter()
        .flat_map(|grant| &grant.types)
        .map(|t| {
            json!({
                "from": t.span.from,
                "to": t.span.to,
                "size": t.span.diameter as f64 / 1e6,
                "drill": t.span.drill as f64 / 1e6,
                "micro": t.kind == crate::contract::TauDrillKind::Micro,
            })
        })
        .collect();
    let mut plan = json!({
        "first": first,
        "layers": layers,
        "no_via_in_pad": !request.policy.allow_via_in_pad,
        "via_in_pad": under,
        "vias": vias
    });
    // The filled and capped via the process makes in a pad: the size the
    // board's own rule allows in the pads of an under-pad escape. Left out
    // when there is none, so a Tau without the field still takes the plan.
    let policy = &request.policy;
    let filled: Vec<String> = crate::underpad_components(request).into_iter().collect();
    if policy.allow_via_in_pad && policy.via_in_pad_land_extra_nm > 0 && !filled.is_empty() {
        let drill = policy.via_in_pad_drill_nm();
        plan["pad_vias"] = json!([{
            "parts": filled,
            "size": (drill + policy.via_in_pad_land_extra_nm) as f64 / 1e6,
            "drill": drill as f64 / 1e6,
        }]);
    }
    // What the owner of the board has overridden. Tau counts rule errors to
    // tell whether a route made the board worse, and spends passes on the
    // ones it sees as new; told which are accepted, it does neither for
    // them. The verdict on the board stays with the board check. Left out
    // when there are none, so a Tau without the field still takes the plan.
    if !request.overrides.is_empty() {
        let accepted: Vec<Value> = request
            .overrides
            .iter()
            .map(|finding| json!({"code": finding.code, "names": finding.parts}))
            .collect();
        plan["accepted"] = json!(accepted);
    }
    plan
}

/// The board without the vias and stubs the export laid from plane pads to
/// their planes, and how many of them there were.
///
/// They help a router that cannot reach an inner plane. Tau can, keeps copper
/// it is given where it is, and lets pads near each other share a via, so for
/// Tau they are only in the way. A via the design fixes stays.
fn without_plane_copper(text: &str) -> (String, usize) {
    use crate::island_vias::{block_end, next_block};
    let quoted = |block: &str, tag: &str| {
        let rest = &block[block.find(tag)? + tag.len()..];
        rest.split('"').next().map(ToString::to_string)
    };
    // The export writes the board's name as the title, and derives every id
    // from it.
    let Some(name) = quoted(text, "(title \"") else {
        return (text.to_string(), 0);
    };
    let count = text.matches("(via").count() + text.matches("(segment").count();
    let laid = synth_pcb::uuid_v5::plane_copper(&name, count);
    let (mut out, mut rest, mut gone) = (String::with_capacity(text.len()), text, 0);
    while let Some(at) = next_block(rest) {
        let Some(end) = block_end(&rest[at..]).map(|end| at + end) else {
            break;
        };
        if quoted(&rest[at..end], "(uuid \"").is_some_and(|id| laid.contains(&id)) {
            out.push_str(rest[..at].trim_end_matches([' ', '\t']));
            rest = rest[end..].trim_start_matches('\n');
            gone += 1;
        } else {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    (out, gone)
}

/// Names the board an earlier route of this design left, routed or part
/// routed. Its copper is put back for every net the change since did not
/// touch, and only the rest is routed.
pub const ROUTE_FROM_ENV: &str = "SYNTH_TAU_ROUTE_FROM";

/// The copper of the earlier board named by [`ROUTE_FROM_ENV`] put back on
/// the bare board, when there is such a board and anything of it still holds.
fn carried_over(bare: &str) -> Option<(String, crate::tau_resume::Carried)> {
    let path = std::env::var_os(ROUTE_FROM_ENV).filter(|path| !path.is_empty())?;
    let previous = fs::read_to_string(path).ok()?;
    crate::tau_resume::with_previous_copper(bare, &previous)
}

/// Write the board Tau starts from, with its project and rules beside it,
/// where Tau reads them. Returns its path, how many plane vias and stubs
/// were left out, and what was carried over from an earlier route.
fn write_input(
    request: &RouteRequest,
    source: &str,
    work: &Path,
) -> Result<(PathBuf, usize, crate::tau_resume::Carried), RouterFailure> {
    let baseline = request.baseline_path();
    let dir = work.join("input");
    fs::create_dir_all(&dir).map_err(io)?;
    let (bare, removed) = without_plane_copper(source);
    let (bare, carried) = match carried_over(&bare) {
        Some((with, carried)) => (with, carried),
        None => (bare, crate::tau_resume::Carried::default()),
    };
    let input = dir.join(baseline.file_name().expect("baseline filename"));
    fs::write(&input, bare).map_err(io)?;
    for path in [
        request.baseline_project_path(),
        request.baseline_rules_path(),
    ] {
        if path.is_file() {
            let beside = path.file_name().expect("a file in the output directory");
            fs::copy(&path, input.with_file_name(beside)).map_err(io)?;
        }
    }
    Ok((input, removed, carried))
}

/// Which nets stay open and what is in their way, for whoever decides the
/// next attempt.
fn stuck(report: &Value) -> String {
    let mut lines = Vec::new();
    for net in report["stuck"].as_array().into_iter().flatten().take(8) {
        let name = net["net"].as_str().unwrap_or("?");
        let blockers: Vec<String> = net["blockers"]
            .as_array()
            .into_iter()
            .flatten()
            .take(3)
            .map(|b| {
                format!(
                    "{} on {} at ({}, {}) mm",
                    b["net"].as_str().unwrap_or("?"),
                    b["layer"].as_str().unwrap_or("?"),
                    b["at"][0],
                    b["at"][1]
                )
            })
            .collect();
        lines.push(if net["walled"] == true {
            format!("{name} is shut in by fixed copper, a keepout or the board edge")
        } else if blockers.is_empty() {
            format!("{name} found no way")
        } else {
            format!("{name} is blocked by {}", blockers.join(", "))
        });
    }
    lines.join("; ")
}

fn check_board(run: &crate::process::Invocation) -> Result<Value, RouterFailure> {
    let fail = |reason, message: String| {
        RouterFailure::for_stage(ENGINE, RouterStage::Route, reason, message)
            .with_exit_code(run.exit_code)
    };
    if run.timed_out {
        return Err(fail(
            Reason::Timeout,
            "Tau exceeded its wall-clock budget".into(),
        ));
    }
    if run.cancelled {
        return Err(fail(Reason::Cancelled, "Tau was cancelled".into()));
    }
    let parsed = serde_json::from_str::<Value>(run.stdout.trim());
    match (run.exit_code, parsed) {
        (Some(0), Ok(report))
            if !run.output_truncated && report["status"] == "clean" && report["opens"] == 0 =>
        {
            Ok(report)
        }
        // Every connection made, and rule errors of Tau's own counting. Tau
        // does not know what the owner of the board has overridden, so the
        // board check that follows the route, which does, is the judge of
        // those: a finding nobody accepted blocks the board there.
        (Some(3), Ok(report)) if !run.output_truncated && report["opens"] == 0 => Ok(report),
        (Some(3), Ok(report)) => {
            let why = stuck(&report);
            let mut failure = fail(
                Reason::Rejected,
                format!(
                    "Tau left {} open connections and new rule errors {}{}{}",
                    report["opens"],
                    report["new_errors"],
                    if why.is_empty() { "" } else { ": " },
                    why
                ),
            );
            if !why.is_empty() {
                failure = failure.with_remediation(
                    "give the blocked nets room: route them first, keep the blocking nets to \
                     another layer, or move the parts apart",
                );
            }
            Err(failure)
        }
        (Some(0), _) => Err(fail(
            Reason::MalformedOutput,
            "Tau did not confirm a clean board".into(),
        )),
        (code, _) => Err(fail(
            if matches!(code, Some(2 | 5)) {
                Reason::Unsupported
            } else {
                Reason::Crashed
            },
            format!(
                "Tau failed: {}",
                crate::freerouting::first_line(&run.combined_output())
                    .chars()
                    .take(500)
                    .collect::<String>()
            ),
        )),
    }
}

/// Rounds without a new low in the room nets still share, after which a search
/// has stopped getting anywhere when timing information is unavailable.
const STUCK_ROUNDS: u64 = 10;

/// What part of the first round's conflicts has to be left for a search to be
/// called stuck, as one in so many. Fewer may still settle, and those rounds
/// cost little: on real boards the last dozen has gone after such a wait.
const STUCK_SHARE: u64 = 100;

/// Rounds without a new low after which the time since it counts too.
const STALE_ROUNDS: u64 = 3;

/// The part of its limit a search may go on without a new low, as one in so
/// many. Ten rounds of a large board are half an hour, far more than the
/// wait is worth; ten of a small one are seconds.
const STALE_SHARE: f64 = 4.0;

/// Follows a run by what Tau says after each round, and ends one that has
/// stopped getting anywhere. Fixed rules only: nobody has to read along.
#[derive(Default)]
struct Follow {
    /// The least room shared so far, and the round it was reached in.
    low: Option<(u64, u64)>,
    /// Tau's clock at that round, in seconds.
    since: f64,
    /// The limit Tau was given, in seconds. Zero when not known.
    limit: f64,
    /// The room shared after the first round.
    first: u64,
    /// How many rounds of search were reported.
    rounds: u64,
    /// Why the search was ended.
    ended: Option<String>,
}

impl Follow {
    /// Take in one line of Tau's stderr. True once the search should end.
    fn hear(&mut self, line: &str) -> bool {
        let Some(now) = line
            .strip_prefix("progress ")
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        else {
            return false;
        };
        let (round, shared) = (now["round"].as_u64(), now["shared"].as_u64());
        let search = now["stage"] == "search";
        self.rounds += u64::from(search);
        let (true, None, Some(round), Some(shared)) = (search, &self.ended, round, shared) else {
            return false;
        };
        // A new search starts over, on a finer raster for example.
        if round == 1 {
            self.first = shared;
        }
        let seconds = now["seconds"].as_f64().unwrap_or(0.0);
        if round == 1 || self.low.is_none_or(|(_, low)| shared < low) {
            self.low = Some((round, shared));
            self.since = seconds;
        }
        let Some((best, low)) = self.low else {
            return false;
        };
        // The stop file cancels repair as well as negotiation. A burst of
        // cheap local rounds can hit the round count while there is still
        // ample time to finish. Prefer the elapsed budget when available.
        let stale = if self.limit > 0.0 && seconds > 0.0 {
            round >= best + STALE_ROUNDS && (seconds - self.since) * STALE_SHARE > self.limit
        } else {
            round >= best + STUCK_ROUNDS
        };
        if low.saturating_mul(STUCK_SHARE) > self.first && stale {
            self.ended = Some(format!(
                "nets still shared {low} cells after round {round}, no fewer than after round {best}"
            ));
            return true;
        }
        false
    }
}

/// Whether this Tau's help names all of `options`.
fn takes(bin: &Path, options: &[&str]) -> bool {
    crate::process::run(
        bin,
        &["--help".to_string()],
        std::time::Duration::from_secs(10),
        1 << 16,
    )
    .is_ok_and(|run| {
        let help = run.combined_output();
        options.iter().all(|option| help.contains(option))
    })
}

/// Whether Tau is to close the last gaps of a board it routed before.
///
/// The copper of that route is Tau's own. Kept as it lies, it is often what
/// shuts the last connections in, so Tau may move it to close them.
fn finishes(bin: &Path, carried: &crate::tau_resume::Carried) -> bool {
    carried.items > 0 && takes(bin, &["--finish"])
}

/// Pick the limit used by the stale-search cutoff.
fn follow_limit(args: &[String], fallback: std::time::Duration) -> f64 {
    args.iter()
        .position(|arg| arg == "--timeout-s")
        .and_then(|at| args.get(at + 1)?.parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
        .unwrap_or(fallback.as_secs_f64())
}

/// Run Tau, following it when it can be followed.
fn follow(
    request: &RouteRequest,
    bin: &Path,
    mut args: Vec<String>,
    work: &Path,
    timeout: std::time::Duration,
) -> Result<(crate::process::Invocation, Follow), RouterFailure> {
    // Use Tau's own search limit when present, otherwise the process budget.
    let mut follow = Follow {
        limit: follow_limit(&args, timeout),
        ..Follow::default()
    };
    if !takes(bin, &["--progress", "--stop-file"]) {
        return Ok((spawn(request, bin, &args, timeout, &mut |_| {})?, follow));
    }
    let stop = work.join("stop");
    args.extend([
        "--progress".into(),
        "--stop-file".into(),
        stop.display().to_string(),
    ]);
    // Written as it comes in, so that a run can be looked at while it goes on.
    let mut log = fs::File::create(work.join("progress.jsonl")).map_err(io)?;
    // Tau is told to finish while there is still time to write its board.
    // Killed at the limit it leaves nothing, and an hour's copper is lost.
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let (file, after) = (stop.clone(), wrap_up_after(timeout));
    let timer = std::thread::spawn(move || {
        if wait.recv_timeout(after) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            let _ = fs::write(file, "");
        }
    });
    // Tau writes the board as it stands every little while. Each one is
    // copied to where the caller keeps the run's checkpoint, so that a route
    // cut short by a kill, a crash or the machine going down is not lost.
    let standing = args
        .iter()
        .position(|arg| arg == "--output")
        .and_then(|at| args.get(at + 1))
        .map(std::path::PathBuf::from);
    let keep_to = std::env::var_os(KEEP_TO_ENV)
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    // Looked at every few seconds and not only when Tau speaks: it says
    // nothing while it checks and mends the board after the search.
    let (gone, going) = std::sync::mpsc::channel::<()>();
    let keeper = std::thread::spawn(move || {
        let mut kept = None;
        loop {
            let over =
                going.recv_timeout(KEEP_LOOK) != Err(std::sync::mpsc::RecvTimeoutError::Timeout);
            keep_standing(standing.as_deref(), keep_to.as_deref(), &mut kept);
            if over {
                break;
            }
        }
    });
    let run = spawn(request, bin, &args, timeout, &mut |line| {
        if let Some(now) = line.strip_prefix("progress ") {
            let _ = writeln!(log, "{now}");
        }
        if follow.hear(line) {
            // Tau looks for the file after each round. Should it not appear,
            // the search ends by its own limit as it always did.
            let _ = fs::write(&stop, "");
        }
    });
    drop(done);
    let _ = timer.join();
    // Once more when Tau has gone, however it went.
    drop(gone);
    let _ = keeper.join();
    Ok((run?, follow))
}

/// Names the file a route's standing board is copied to while Tau runs: the
/// same file a later run names with [`ROUTE_FROM_ENV`] to go on from it.
pub const KEEP_TO_ENV: &str = "SYNTH_TAU_KEEP_TO";

/// How often the standing board is looked at while Tau runs.
const KEEP_LOOK: std::time::Duration = std::time::Duration::from_secs(5);

/// Copy the board Tau last wrote to `to`, if it changed since `seen`. The
/// copy replaces the file whole: a reader never meets half a board.
fn keep_standing(
    standing: Option<&Path>,
    to: Option<&Path>,
    seen: &mut Option<std::time::SystemTime>,
) {
    let (Some(standing), Some(to)) = (standing, to) else {
        return;
    };
    let Ok(written) = fs::metadata(standing).and_then(|file| file.modified()) else {
        return;
    };
    if *seen == Some(written) {
        return;
    }
    let part = to.with_extension("part");
    if let Some(dir) = to.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if fs::copy(standing, &part).is_ok() && fs::rename(&part, to).is_ok() {
        *seen = Some(written);
    }
}

/// How long into its budget Tau is told to finish. What is left is for its
/// last check by KiCad and for writing the board: a fifth of the budget, and
/// no less than two minutes where the budget has them.
fn wrap_up_after(budget: std::time::Duration) -> std::time::Duration {
    let reserve = (budget / 5).max(std::time::Duration::from_secs(120));
    budget.saturating_sub(reserve).max(budget / 2)
}

fn spawn(
    request: &RouteRequest,
    bin: &Path,
    args: &[String],
    timeout: std::time::Duration,
    heard: &mut dyn FnMut(&str),
) -> Result<crate::process::Invocation, RouterFailure> {
    crate::process::run_heard(
        bin,
        args,
        timeout,
        request
            .limits
            .max_output_bytes
            .min(usize::try_from(request.limits.max_report_bytes).unwrap_or(usize::MAX)),
        heard,
    )
    .map_err(|e| {
        RouterFailure::for_stage(
            ENGINE,
            RouterStage::Route,
            if e.not_found {
                Reason::NotInstalled
            } else {
                Reason::SpawnFailed
            },
            e.detail,
        )
    })
}

/// Keep the board a route that did not finish left behind: one stopped
/// early, and one Tau ended itself with connections still open. The copper
/// it did lay is an hour's work on a large board, and the next route can
/// start from it (see [`ROUTE_FROM_ENV`]).
fn retain_partial(
    request: &RouteRequest,
    routed: &Path,
    followed: &Follow,
    mut failure: RouterFailure,
) -> RouterFailure {
    let partial = request.partial_candidate_path();
    let saved = routed.is_file() && fs::copy(routed, &partial).is_ok();
    if saved {
        // The copper it has gets the same finishing a whole route gets, so
        // that what the board check then reports is what is really left to do.
        crate::finish_partial(request, &partial);
    }
    failure.detail = match (&followed.ended, saved) {
        (Some(why), true) => format!(
            "{} (search ended early: {why}; partial board saved to {})",
            failure.detail,
            partial.display()
        ),
        (Some(why), false) => format!("{} (search ended early: {why})", failure.detail),
        (None, true) => format!(
            "{} (partial board saved to {})",
            failure.detail,
            partial.display()
        ),
        (None, false) => failure.detail,
    };
    failure
}

/// Route the exported board as it stands. Tau reads the widths, clearances
/// and custom rules from the KiCad project beside it, and KiCad judges the
/// result inside Tau before Synth judges it again.
fn board(
    request: &RouteRequest,
    capability: &RouterCapability,
) -> Result<Candidate, RouterFailure> {
    // Also guard direct adapter calls that bypass the top-level dispatcher.
    request.check_package_escapes(ENGINE)?;
    let bin = binary(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            ENGINE,
            RouterStage::Capability,
            Reason::NotInstalled,
            "Tau binary disappeared",
        )
    })?;
    let work = request.work_dir();
    if work.try_exists().map_err(io)? {
        fs::remove_dir_all(&work).map_err(io)?;
    }
    fs::create_dir_all(&work).map_err(io)?;
    for path in [
        request.candidate_path(),
        request.partial_candidate_path(),
        request.router_report_path(),
    ] {
        if path.try_exists().map_err(io)? {
            fs::remove_file(path).map_err(io)?;
        }
    }
    let baseline = request.baseline_path();
    let source = fs::read_to_string(&baseline).map_err(io)?;
    let parsed = crate::pcb_read::PcbBoard::parse(&source)
        .map_err(|e| unsupported(&format!("cannot read Tau baseline: {e}")))?;
    let nets = parsed.nets.values().map(String::as_str).collect();
    let decisions = plan(request, &nets);
    let plan_path = work.join("plan.json");
    crate::write_artifact(&plan_path, &decisions).map_err(io)?;
    let routed = work.join(baseline.file_name().expect("baseline filename"));
    let (input, removed, carried) = write_input(request, &source, &work)?;
    let search = search_secs(request.limits.wall_clock);
    let mut args: Vec<String> = ["autoroute", &input.display().to_string()]
        .map(String::from)
        .to_vec();
    for (option, value) in [
        ("--output", routed.display().to_string()),
        ("--plan", plan_path.display().to_string()),
        ("--timeout-s", search.to_string()),
    ] {
        args.extend([option.to_string(), value]);
    }
    args.extend(finishes(&bin, &carried).then(|| "--finish".to_string()));
    let start = std::time::Instant::now();
    let (run, follow) = follow(request, &bin, args, &work, request.limits.wall_clock)?;
    let duration_ms = start.elapsed().as_millis() as u64;
    fs::write(request.session_log_path(), run.combined_output()).map_err(io)?;
    // Keep what Tau said about an unfinished board: it names the nets in the way.
    if let Ok(report) = serde_json::from_str::<Value>(run.stdout.trim()) {
        crate::write_artifact(&request.router_report_path(), &report).map_err(io)?;
    }
    let report =
        check_board(&run).map_err(|failure| retain_partial(request, &routed, &follow, failure))?;
    if !routed.is_file() {
        return Err(RouterFailure::for_stage(
            ENGINE,
            RouterStage::Import,
            Reason::NoOutput,
            format!("Tau did not write {}", routed.display()),
        ));
    }
    fs::copy(&routed, request.candidate_path()).map_err(io)?;
    Ok(Candidate {
        candidate_path: request.candidate_path(),
        artifacts: RouteArtifacts {
            baseline,
            candidate: Some(request.candidate_path()),
            delivered: Some(request.board_path.clone()),
            session_log: Some(request.session_log_path()),
            router_report: Some(request.router_report_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance: RouterProvenance {
            engine: ENGINE.as_str().into(),
            engine_version: capability.version.clone(),
            runtime_version: capability.runtime_version.clone(),
            profile: request.profile_name.clone(),
            command: run.command,
            settings: BTreeMap::from([
                ("command".into(), "autoroute".into()),
                ("pitch_mm".into(), report["pitch_mm"].to_string()),
                ("search_seconds".into(), search.to_string()),
                ("search_rounds".into(), follow.rounds.to_string()),
                (
                    "search_ended".into(),
                    follow.ended.unwrap_or_else(|| "by Tau".into()),
                ),
                ("plane_copper_removed".into(), removed.to_string()),
                ("carried_over".into(), carried.to_string()),
                ("plan".into(), decisions.to_string()),
            ]),
            input_hash: request.input_hash.clone(),
            output_hash: String::new(),
            source_revision: request.source_revision.clone(),
            duration_ms,
        },
        statistics: RouteStatistics::default(),
    })
}

pub(crate) fn route(
    request: &RouteRequest,
    capability: &RouterCapability,
) -> Result<Candidate, RouterFailure> {
    if !needs_project(request) {
        return board(request, capability);
    }
    let (policy, repour) = project_policy(request)?;
    let bin = binary(&request.tools).ok_or_else(|| {
        RouterFailure::for_stage(
            ENGINE,
            RouterStage::Capability,
            Reason::NotInstalled,
            "Tau binary disappeared",
        )
    })?;
    let work = request.work_dir();
    fs::create_dir_all(&work).map_err(io)?;
    let config = work.join("policy.json");
    crate::write_artifact(&config, &policy).map_err(io)?;
    let output = work.join("routed");
    // route-project requires an absent destination. Never import an earlier run.
    if output.try_exists().map_err(io)? {
        fs::remove_dir_all(&output).map_err(io)?;
    }
    for path in [
        request.candidate_path(),
        request.partial_candidate_path(),
        request.router_report_path(),
    ] {
        if path.try_exists().map_err(io)? {
            fs::remove_file(path).map_err(io)?;
        }
    }
    let baseline = request.baseline_path();
    let start = std::time::Instant::now();
    let (run, followed, pitch, rounds) = search(request, &bin, &config, &output, repour, start)?;
    let duration_ms = start.elapsed().as_millis() as u64;
    let routed = output.join(baseline.file_name().expect("baseline filename"));
    let report = check_result(&run)
        .map_err(|failure| retain_partial(request, &routed, &followed, failure))?;
    if let Some(rules) = &request.routing_rules {
        for pair in &rules.planar_usb {
            check_usb(&report, pair)?;
        }
    }
    crate::write_artifact(&request.router_report_path(), &report).map_err(io)?;
    if !routed.is_file() {
        return Err(RouterFailure::for_stage(
            ENGINE,
            RouterStage::Import,
            Reason::NoOutput,
            format!("Tau did not write {}", routed.display()),
        ));
    }
    fs::copy(routed, request.candidate_path()).map_err(io)?;
    let mut statistics = RouteStatistics::default();
    statistics.engine_findings.insert(
        "tau_synth_returns".into(),
        report["synth_returns"].to_string(),
    );
    Ok(Candidate {
        candidate_path: request.candidate_path(),
        artifacts: RouteArtifacts {
            baseline: request.baseline_path(),
            candidate: Some(request.candidate_path()),
            delivered: Some(request.board_path.clone()),
            session_log: Some(request.session_log_path()),
            router_report: Some(request.router_report_path()),
            ..RouteArtifacts::default()
        }
        .resolved(),
        provenance: RouterProvenance {
            engine: ENGINE.as_str().into(),
            engine_version: capability.version.clone(),
            runtime_version: capability.runtime_version.clone(),
            profile: request.profile_name.clone(),
            command: run.command,
            settings: BTreeMap::from([
                ("pitch_nm".into(), pitch.to_string()),
                (
                    "attempted_pitches_nm".into(),
                    if pitch == PITCH_NM {
                        pitch.to_string()
                    } else {
                        format!("{PITCH_NM},{pitch}")
                    },
                ),
                ("repair_rounds".into(), rounds.to_string()),
                ("repour".into(), repour.to_string()),
                ("policy".into(), config.display().to_string()),
            ]),
            input_hash: request.input_hash.clone(),
            output_hash: String::new(),
            source_revision: request.source_revision.clone(),
            duration_ms,
        },
        statistics,
    })
}

#[cfg(test)]
mod tests {
    /// Routed on with its copper fixed, a board kept the last few connections
    /// open however often Tau was asked. Moving that copper closed them.
    #[cfg(unix)]
    #[test]
    fn tau_may_move_the_copper_of_an_earlier_route_to_finish_it() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let tau = |name: &str, help: &str| {
            let path = dir.path().join(name);
            fs::write(&path, format!("#!/bin/sh\necho '{help}'\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let new = tau("new", "tau autoroute [--fresh] [--finish] [--progress]");
        let old = tau("old", "tau autoroute [--fresh] [--progress]");
        let carried = crate::tau_resume::Carried {
            nets: 1,
            items: 3,
            reopened: 0,
        };
        assert!(finishes(&new, &carried));
        assert!(!finishes(&old, &carried), "an older Tau has no such option");
        let nothing = crate::tau_resume::Carried::default();
        assert!(!finishes(&new, &nothing), "a first route is a whole search");
    }

    #[test]
    fn tau_is_told_to_finish_while_there_is_time_to_write_its_board() {
        let secs = std::time::Duration::from_secs;
        assert_eq!(wrap_up_after(secs(3600)), secs(2880));
        // Two minutes at the least are kept for the last check.
        assert_eq!(wrap_up_after(secs(400)), secs(280));
        // A budget too short for that is split in half.
        assert_eq!(wrap_up_after(secs(60)), secs(30));
    }

    use super::*;
    use crate::process::Invocation;

    fn request() -> RouteRequest {
        let mut req = RouteRequest::new(Path::new("test.kicad_pcb"), Path::new("out"), ENGINE);
        req.use_profile_floor("jlcpcb", 2);
        req.routing_rules = Some(serde_json::from_value(json!({
            "schema":"synth.routing-rules.v1", "layers":2, "return_metric":"per_axis",
            "dielectric_nm":1_530_000, "medium_nm":6_000_000, "via_clearance_nm":200_000,
            "nets":{
                "REF":{"id":8,"role":"ground"},
                "VBUS":{"id":9,"role":"dc_rail","trace_width_nm":500_000,"ampacity_width_nm":700_000}
            }
        })).unwrap());
        req
    }

    /// A board kept with joins still open is finished by the limits the
    /// export wrote, which stand beside the export and not beside the copy.
    #[test]
    fn a_partial_board_is_finished_by_the_exports_own_limits() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path();
        let req = RouteRequest::new(&out.join("b.kicad_pcb"), out, ENGINE);
        fs::write(
            out.join(format!("{}.kicad_pro", req.stem)),
            r#"{"board":{"design_settings":{"rules":{"min_via_diameter":0.6}}}}"#,
        )
        .unwrap();
        fs::write(out.join(format!("{}.kicad_dru", req.stem)), "(version 1)\n").unwrap();
        fs::create_dir_all(req.work_dir()).unwrap();
        let routed = out.join("routed.kicad_pcb");
        let small = r#"(kicad_pcb (version 20240108) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "") (net 1 "SIG")
  (gr_rect (start 0 0) (end 20 20) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))
  (via (at 10 10) (size 0.45) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1)))
"#;
        fs::write(&routed, small).unwrap();
        let failure =
            RouterFailure::for_stage(ENGINE, RouterStage::Route, Reason::ValidationFailed, "open");
        let kept = retain_partial(&req, &routed, &Follow::default(), failure);
        assert!(
            kept.detail.contains("partial board saved"),
            "{}",
            kept.detail
        );
        let partial = req.partial_candidate_path();
        let text = fs::read_to_string(&partial).unwrap();
        assert!(text.contains("(size 0.6)"), "{text}");
        // Tau's own board is left as it wrote it, and the borrowed project
        // files do not stay behind.
        assert_eq!(fs::read_to_string(&routed).unwrap(), small);
        assert!(!partial.with_extension("kicad_pro").exists());
    }

    /// Tau's process block carries the board's own limits, the ones a
    /// profile name could not: the request holds the resolved profile.
    #[test]
    fn tau_routes_to_the_limits_the_board_states() {
        let parsed = synth_parser::parse(
            "board \"b\" { layers 2\nlimits { min_drill 0.25mm min_annular_ring 0.1mm min_hole_clearance 0.3mm min_edge_clearance 0.4mm } }",
            "limits.synth",
        );
        let board = synth_ir::lower(
            &parsed.ast.expect("parses"),
            &synth_registry::Registry::default(),
            "limits.synth",
        )
        .board
        .expect("lowers");
        let mut req = request();
        req.use_board_floor(&board);
        let config = policy(&req, &[]).unwrap();
        let process = &config["process"];
        assert_eq!(process["min_drill"], 250_000);
        assert_eq!(process["ring"], 100_000);
        assert_eq!(process["hole_copper"], 300_000);
        assert_eq!(process["npth_clearance"], 300_000);
        assert_eq!(process["edge"], 400_000);
    }

    #[test]
    fn tau_hdi_keeps_the_ordinary_drill_floor_without_a_span_grant() {
        let mut req = request();
        req.routing_rules.as_mut().unwrap().layers = 6;
        req.use_profile_floor("jlc-hdi", 6);
        let config = policy(&req, &[]).unwrap();
        assert!(config.get("span_vias").is_none());
        assert_eq!(config["process"]["ring"], 100_000);
        req.policy.min_annular_ring_nm = 150_000;
        assert_eq!(policy(&req, &[]).unwrap()["process"]["ring"], 150_000);
    }

    #[test]
    fn tau_hdi_requires_a_schedule_and_a_compatible_stack() {
        let mut req = request();
        assert!(policy(&req, &[]).unwrap().get("span_vias").is_none());
        let schedule = json!({"through":true,"types":[{"kind":"micro",
            "span":{"from":"F.Cu","to":"In1.Cu","diameter":300_000,"drill":100_000}}]});
        req.tau_span_vias = Some(serde_json::from_value(schedule.clone()).unwrap());
        req.routing_rules.as_mut().unwrap().layers = 6;
        assert!(policy(&req, &[]).is_err());
        req.use_profile_floor("jlc-hdi", 6);
        assert_eq!(policy(&req, &[]).unwrap()["span_vias"], schedule);
        req.tau_span_vias.as_mut().unwrap().types[0].span.drill -= 1;
        assert!(policy(&req, &[]).is_err());
    }

    #[test]
    fn tau_retries_work_limited_deep_or_hdi_routes_on_a_coarser_grid() {
        let mut run = crate::process::Invocation {
            command: vec![],
            cwd: PathBuf::default(),
            stderr: String::new(),
            exit_code: Some(3),
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            stdout: json!({"status":"partial_legal","saved":false,"scope_complete":false,
                "verification":{"opens":1},"stop_reason":"work_budget"})
            .to_string(),
        };
        assert_eq!(retry_pitch(8, false, &run), Some(228_000));
        assert_eq!(retry_pitch(6, true, &run), Some(250_000));
        for count in (10..=32).step_by(2) {
            assert_eq!(retry_pitch(count, false, &run), Some(250_000));
        }
        run.stdout = run.stdout.replace("work_budget", "blocked");
        assert_eq!(retry_pitch(32, false, &run), Some(228_000));
        assert_eq!(retry_pitch(6, true, &run), Some(228_000));
        run.output_truncated = true;
        assert_eq!(retry_pitch(32, false, &run), None);
    }

    #[test]
    fn tau_uses_board_space_ink_on_both_faces_when_the_profile_sets_a_gap() {
        let board = crate::pcb_read::PcbBoard::parse(
            r#"(kicad_pcb
          (gr_line (start 1 2) (end 3 4) (stroke (width 0.12)) (layer "B.SilkS"))
          (footprint "demo" (layer "F.Cu") (at 7 11)
            (fp_rect (start 1 2) (end 2 3) (stroke (width 0.1)) (fill solid) (layer "F.SilkS")))
          (gr_line (start 1 2) (end 3 4) (stroke (width 0.1)) (layer "F.Fab")))"#,
        )
        .unwrap();
        assert!(via_silk(&board, 0).is_none());
        let ink = via_silk(&board, 150_000).unwrap();
        assert_eq!(ink["gap_nm"], 150_000);
        assert_eq!(ink["strokes"].as_array().unwrap().len(), 5);
        assert_eq!(
            ink["strokes"][0],
            json!([[1_000_000, 2_000_000], [3_000_000, 4_000_000], 120_000])
        );
        assert_eq!(ink["fills"][0][0], json!([8_000_000, 13_000_000]));
    }

    #[test]
    fn tau_preserves_compiler_roles_widths_and_process_floors() {
        let req = request();
        let data = policy(&req, &[]).unwrap();
        assert_eq!(data["synth_rules"], json!(req.routing_rules));
        assert_eq!(data["editable"], json!(["REF", "VBUS"]));
        assert_eq!(data["process"]["clearance"], req.policy.min_clearance_nm);
        let profile = synth_drc::ManufacturerProfile::for_layers(&req.profile_name, 2);
        assert!(profile.min_pad_to_pad_nm > 0);
        assert_eq!(
            data["process"]["via_pad_clearance"],
            profile.min_pad_to_pad_nm
        );
        assert_eq!(data["class"]["min_width"], req.policy.min_track_width_nm);
    }

    #[test]
    fn tau_preserves_pins_and_refuses_missing_rules_or_unsupported_stacks() {
        let mut req = request();
        req.net_layers.push(crate::NetLayers {
            net: "VBUS".into(),
            layers: vec!["F.Cu".into()],
        });
        assert_eq!(
            policy(&req, &[]).unwrap()["synth_rules"]["nets"]["VBUS"]["track_layers"],
            json!(["F.Cu"])
        );
        req.net_layers.push(req.net_layers[0].clone());
        assert_eq!(policy(&req, &[]).unwrap_err().reason, Reason::Unsupported);
        req.net_layers.clear();
        for n in (4..=32).step_by(2) {
            req.routing_rules.as_mut().unwrap().layers = n;
            assert_eq!(
                policy(&req, &[]).unwrap()["class"]["track_layers"]
                    .as_array()
                    .unwrap()
                    .len(),
                n as usize
            );
        }
        req.routing_rules.as_mut().unwrap().layers = 33;
        assert_eq!(policy(&req, &[]).unwrap_err().reason, Reason::Unsupported);
        req.routing_rules = None;
        assert_eq!(policy(&req, &[]).unwrap_err().reason, Reason::Unsupported);
    }

    #[test]
    fn tau_reports_the_required_package_escape_without_suggesting_a_layer_change() {
        let mut req = request();
        req.escapes.push(crate::contract::EscapeRequest {
            refdes: "U1".into(),
            method: Some("underpad".into()),
            layers: Vec::new(),
        });
        let error = policy(&req, &[]).unwrap_err();
        assert_eq!(error.reason, Reason::Unsupported);
        assert!(error.detail.contains("U1"));
        assert!(error.remediation.contains("escape"));
        assert!(!error.remediation.contains("layers"));
    }

    #[test]
    fn tau_excludes_plane_layers_and_refuses_impossible_pins() {
        let mut req = request();
        req.routing_rules.as_mut().unwrap().layers = 6;
        let planes = ["In1.Cu".to_string(), "In4.Cu".to_string()];
        let data = policy(&req, &planes).unwrap();
        let layers = json!(["F.Cu", "In2.Cu", "In3.Cu", "B.Cu"]);
        assert_eq!(data["class"]["track_layers"], layers);
        assert_eq!(data["class"]["fixed_tracks"]["track_layers"], layers);
        for layer in ["In1.Cu", "In5.Cu"] {
            req.net_layers = vec![crate::NetLayers {
                net: "VBUS".into(),
                layers: vec![layer.into()],
            }];
            assert_eq!(
                policy(&req, &planes).unwrap_err().reason,
                Reason::Unsupported
            );
        }
    }

    #[test]
    fn tau_requires_a_verified_complete_report_even_after_a_zero_exit() {
        let mut data = json!({
            "status":"complete_verified","scope_complete":true,"saved":true,
            "verification":{"opens":0},"reopened":{"opens":0},
            "synth_returns":{"code":"W-SYNTH-DRC-016","warnings":[]}
        });
        let mut run = Invocation {
            command: vec![],
            stdout: data.to_string(),
            stderr: String::new(),
            exit_code: Some(0),
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            cwd: PathBuf::new(),
        };
        assert_eq!(check_result(&run).unwrap(), data);
        data["reopened"]["opens"] = json!(1);
        run.stdout = data.to_string();
        assert_eq!(
            check_result(&run).unwrap_err().reason,
            Reason::MalformedOutput
        );
        run.stdout = "{}".into();
        assert_eq!(
            check_result(&run).unwrap_err().reason,
            Reason::MalformedOutput
        );
        run.exit_code = Some(3);
        assert_eq!(check_result(&run).unwrap_err().reason, Reason::Rejected);
        run.timed_out = true;
        assert_eq!(check_result(&run).unwrap_err().reason, Reason::Timeout);
    }

    #[test]
    fn tau_gets_two_thirds_of_whatever_the_budget_is() {
        let secs = |s| search_secs(std::time::Duration::from_secs(s));
        assert_eq!(
            (secs(0), secs(300), secs(2400), secs(7200)),
            (1, 200, 1600, 4800)
        );
    }

    #[test]
    fn a_standing_board_is_copied_when_it_changes_and_only_then() {
        let dir = std::env::temp_dir().join(format!("synth_keep_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (standing, to) = (dir.join("out.kicad_pcb"), dir.join("kept/run.kicad_pcb"));
        let mut seen = None;
        // Nothing written yet, and nothing kept.
        keep_standing(Some(&standing), Some(&to), &mut seen);
        assert!(!to.exists());
        fs::write(&standing, "(first)").unwrap();
        keep_standing(Some(&standing), Some(&to), &mut seen);
        assert_eq!(fs::read_to_string(&to).unwrap(), "(first)");
        // Unchanged: a file put there since is not written over.
        fs::write(&to, "(other)").unwrap();
        keep_standing(Some(&standing), Some(&to), &mut seen);
        assert_eq!(fs::read_to_string(&to).unwrap(), "(other)");
        fs::write(&standing, "(second, longer)").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&standing)
            .unwrap()
            .set_modified(later)
            .unwrap();
        keep_standing(Some(&standing), Some(&to), &mut seen);
        assert_eq!(fs::read_to_string(&to).unwrap(), "(second, longer)");
        assert!(!to.with_extension("part").exists());
        // No place named: nothing is done.
        keep_standing(Some(&standing), None, &mut seen);
        let _ = fs::remove_dir_all(&dir);
    }

    fn finished(code: i32, stdout: &Value) -> Invocation {
        Invocation {
            command: vec![],
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: Some(code),
            timed_out: false,
            cancelled: false,
            output_truncated: false,
            cwd: PathBuf::new(),
        }
    }

    fn told(follow: &mut Follow, shared: &[u64]) -> Option<usize> {
        shared.iter().enumerate().position(|(i, shared)| {
            let now = json!({"stage": "search", "round": i + 1, "shared": shared, "open": 0});
            follow.hear(&format!("progress {now}"))
        })
    }

    #[test]
    fn a_search_that_gets_nowhere_is_ended_and_one_that_gains_is_not() {
        let gains: Vec<u64> = (0..40).map(|i| 4000 - i * 50).collect();
        assert_eq!(told(&mut Follow::default(), &gains), None);
        // A new low every few rounds is slow, but it is a gain.
        let slow: Vec<u64> = (0..40).map(|i| 4000 - i / 6 * 50 + i % 6).collect();
        assert_eq!(told(&mut Follow::default(), &slow), None);
        // The low of round 5 stands: ten rounds later it is over, once.
        let mut stuck = vec![9000, 7000, 6000, 5500, 5000];
        stuck.extend([5200; 20]);
        let mut follow = Follow::default();
        assert_eq!(told(&mut follow, &stuck), Some(14));
        assert!(follow.ended.as_ref().unwrap().contains("5000 cells"));
        assert!(!follow.hear(r#"progress {"stage":"search","round":26,"shared":5200}"#));
        assert_eq!(follow.rounds, 16);
        // The last few may still settle, and nothing shared is a finished
        // search. Other lines say nothing.
        let mut few = vec![9000, 800, 80];
        few.extend([85; 30]);
        assert_eq!(told(&mut Follow::default(), &few), None);
        assert_eq!(told(&mut Follow::default(), &[0; 30]), None);
        assert!(!Follow::default().hear("round 3: 12 nets moved"));
    }

    #[test]
    fn a_slow_search_that_gets_nowhere_is_ended_by_the_time_it_has_waited() {
        let line = |round: u64, shared: u64, seconds: u64| {
            format!(
                r#"progress {{"stage":"search","round":{round},"shared":{shared},"seconds":{seconds}}}"#
            )
        };
        // Three minutes a round under a limit of forty: the low of round 3
        // has stood for ten minutes after round 6, and that is a quarter.
        let mut slow = Follow {
            limit: 2400.0,
            ..Follow::default()
        };
        let shared = [47_000, 10_000, 7_000, 7_100, 7_200, 7_050, 7_300];
        let ended: Vec<bool> = (0..7)
            .map(|i| slow.hear(&line(i + 1, shared[i as usize], (i + 1) * 200)))
            .collect();
        assert_eq!(ended, [false, false, false, false, false, false, true]);
        assert!(slow.ended.as_ref().unwrap().contains("7000 cells"));
        // Cheap rounds do not cancel the later repair. Without a time
        // budget the fallback still ends a run after ten flat rounds.
        let mut quick = Follow {
            limit: 2400.0,
            ..Follow::default()
        };
        let mut unknown = Follow::default();
        for i in 0..7 {
            assert!(!quick.hear(&line(i + 1, shared[i as usize], (i + 1) * 2)));
            assert!(!unknown.hear(&line(i + 1, shared[i as usize], (i + 1) * 200)));
        }
        for round in 8..=13 {
            assert!(!quick.hear(&line(round, 7100, round * 2)));
            assert_eq!(unknown.hear(&line(round, 7100, round * 200)), round == 13);
        }
        assert!(quick.hear(&line(14, 7100, 607)));
        // Still falling is never stale, however slow.
        let mut gains = Follow {
            limit: 2400.0,
            ..Follow::default()
        };
        for i in 0..12_u64 {
            assert!(!gains.hear(&line(i + 1, 40_000 - i * 3_000, (i + 1) * 400)));
        }
    }

    #[test]
    fn route_project_stale_cutoff_uses_its_process_budget() {
        let project_args = vec!["route-project".to_string()];
        let process_budget = std::time::Duration::from_mins(40);
        let mut project = Follow {
            limit: follow_limit(&project_args, process_budget),
            ..Follow::default()
        };
        let line = |round: u64, shared: u64, seconds: u64| {
            format!(
                r#"progress {{"stage":"search","round":{round},"shared":{shared},"seconds":{seconds}}}"#
            )
        };
        let progress = [
            (1, 47_000, 200),
            (2, 10_000, 400),
            (3, 7_000, 600),
            (4, 7_100, 800),
            (5, 7_200, 1_000),
            (6, 7_300, 1_200),
            (7, 7_400, 1_400),
        ];
        let ended: Vec<bool> = progress
            .into_iter()
            .map(|(round, shared, seconds)| project.hear(&line(round, shared, seconds)))
            .collect();
        assert_eq!(ended, [false, false, false, false, false, false, true]);

        let autoroute_args = vec![
            "autoroute".to_string(),
            "--timeout-s".to_string(),
            "1600".to_string(),
        ];
        assert_eq!(follow_limit(&autoroute_args, process_budget), 1_600.0);
    }

    #[test]
    fn tau_routes_the_exported_board_unless_only_the_project_route_measures_it() {
        let mut req = request();
        assert!(!needs_project(&req));
        req.tau_span_vias = Some(crate::contract::TauSpanVias {
            through: true,
            types: vec![],
        });
        assert!(!needs_project(&req));
        req.tau_span_vias.as_mut().unwrap().through = false;
        assert!(needs_project(&req));
    }

    #[test]
    fn tau_gets_planes_without_vias_but_keeps_the_ones_the_design_fixes() {
        const SOURCE: &str = r#"board "planes" {
  layers 4
  outline 30mm x 20mm
  netclass "PWR" { trace_width 0.3mm clearance 0.2mm plane layers "F.Cu", "In2.Cu", "B.Cu" }
  component R1: resistor "r_generic_0603" value "10k"
  component R2: resistor "r_generic_0603" value "10k"
  power "+5V" 5v class "PWR" { R1.p1, R2.p1 }
  power "GND" 0v { R1.p2, R2.p2 }
}
"#;
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let registry = synth_registry::load_dir(&root.join("registry/parts")).unwrap();
        let parsed = synth_parser::parse(SOURCE, "planes.synth");
        let board = synth_ir::lower(&parsed.ast.unwrap(), &registry, "planes.synth")
            .board
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let placement = dir.path().join("fixed.placement.layout.toml");
        std::fs::write(&placement, "[[vias]]\nx = 3.5\ny = -4.25\nnet = \"+5V\"\n").unwrap();
        let sidecars = synth_kicad::Sidecars {
            placement: Some(placement),
            ..synth_kicad::Sidecars::default()
        };
        let exported =
            synth_kicad::export_with_sidecars(&board, &dir.path().join("out"), &sidecars, false)
                .unwrap();
        let text = std::fs::read_to_string(exported.pcb_path).unwrap();
        let before = crate::pcb_read::PcbBoard::parse(&text).unwrap();
        let (bare, gone) = without_plane_copper(&text);
        let after = crate::pcb_read::PcbBoard::parse(&bare).unwrap();

        assert_eq!(after.vias.len(), 1, "only the fixed via stays");
        assert!(after.vias[0].source.contains("(locked yes)"));
        assert_eq!(
            (after.vias[0].at.x_nm, after.vias[0].at.y_nm),
            (3_500_000, -4_250_000)
        );
        assert!(after.segments.is_empty());
        assert!(before.vias.len() > 2 && !before.segments.is_empty());
        assert_eq!(gone, before.vias.len() - 1 + before.segments.len());
        assert_eq!(after.zones.len(), before.zones.len(), "the planes stay");
        assert_eq!(after.footprints.len(), before.footprints.len());
    }

    #[test]
    fn tau_plan_carries_the_order_and_layer_pins_of_nets_on_the_board() {
        let mut req = request();
        req.routing_order = vec!["VBUS".into(), "GONE".into()];
        req.net_layers = vec![
            crate::NetLayers {
                net: "REF".into(),
                layers: vec!["B.Cu".into()],
            },
            crate::NetLayers {
                net: "GONE".into(),
                layers: vec!["F.Cu".into()],
            },
        ];
        let nets = ["REF", "VBUS"].into_iter().collect();
        assert_eq!(
            plan(&req, &nets),
            json!({"first":["VBUS"],"layers":{"REF":["B.Cu"]},"no_via_in_pad":true,"via_in_pad":[],"vias":[]})
        );
        req.policy.allow_via_in_pad = true;
        assert_eq!(plan(&req, &nets)["no_via_in_pad"], false);
        // No override, no field: an older Tau still takes the plan.
        assert!(plan(&req, &nets).get("accepted").is_none());
        req.overrides = vec![crate::contract::OverriddenFinding {
            code: "solder_mask_bridge".into(),
            parts: vec!["RP1".into(), "+1V1".into()],
            at_least_nm: None,
        }];
        assert_eq!(
            plan(&req, &nets)["accepted"],
            json!([{"code":"solder_mask_bridge","names":["RP1","+1V1"]}])
        );
    }

    #[test]
    fn tau_plan_sizes_the_filled_via_for_the_pads_of_an_underpad_escape() {
        let mut req = request();
        let nets = std::collections::BTreeSet::new();
        req.escapes = vec![
            crate::contract::EscapeRequest {
                refdes: "J1".into(),
                method: Some("underpad".into()),
                layers: vec![],
            },
            crate::contract::EscapeRequest {
                refdes: "U1".into(),
                method: Some("channel".into()),
                layers: vec![],
            },
        ];
        req.policy.via_in_pad_land_extra_nm = 150_000;
        req.policy.via_in_pad_min_drill_nm = 150_000;
        // Not without the board's approval of vias in pads.
        assert!(plan(&req, &nets).get("pad_vias").is_none());
        req.policy.allow_via_in_pad = true;
        assert_eq!(
            plan(&req, &nets)["pad_vias"],
            json!([{"parts":["J1"],"size":0.3,"drill":0.15}])
        );
        // A part declared `escape off` takes no via in its pads.
        req.escapes_off = ["J1".to_string()].into_iter().collect();
        assert!(plan(&req, &nets).get("pad_vias").is_none());
    }

    #[test]
    fn tau_plan_carries_span_vias_and_they_reach_a_layered_escape() {
        let mut req = request();
        let escape = crate::contract::EscapeRequest {
            refdes: "J1".into(),
            method: Some("underpad".into()),
            layers: vec!["In1.Cu".into()],
        };
        assert!(!req.tau_escapes(&escape, Some("F.Cu")));
        req.tau_span_vias = Some(
            serde_json::from_value(json!({"through":true,"types":[{"kind":"micro",
                "span":{"from":"F.Cu","to":"In1.Cu","diameter":300_000,"drill":100_000}}]}))
            .unwrap(),
        );
        assert!(req.tau_escapes(&escape, Some("F.Cu")));
        let nets = std::collections::BTreeSet::new();
        assert_eq!(
            plan(&req, &nets)["vias"],
            json!([{"from":"F.Cu","to":"In1.Cu","size":0.3,"drill":0.1,"micro":true}])
        );
        let other = crate::contract::EscapeRequest {
            method: Some("channel".into()),
            ..escape
        };
        assert!(!req.tau_escapes(&other, Some("F.Cu")));
    }

    #[test]
    fn tau_layered_escape_requires_a_connected_span_path_from_the_pad_side() {
        let mut req = request();
        let escape = crate::contract::EscapeRequest {
            refdes: "J1".into(),
            method: Some("underpad".into()),
            layers: vec!["In1.Cu".into(), "In2.Cu".into()],
        };
        req.tau_span_vias = Some(
            serde_json::from_value(json!({"through":false,"types":[
                {"kind":"micro","span":{"from":"F.Cu","to":"In1.Cu","diameter":300_000,"drill":100_000}},
                {"kind":"micro","span":{"from":"In2.Cu","to":"B.Cu","diameter":300_000,"drill":100_000}}
            ]}))
            .unwrap(),
        );
        assert!(!req.tau_escapes(&escape, Some("F.Cu")));
        assert!(!req.tau_escapes(&escape, Some("B.Cu")));

        req.tau_span_vias.as_mut().unwrap().types.push(
            serde_json::from_value(json!({"kind":"micro",
                "span":{"from":"In1.Cu","to":"In2.Cu","diameter":300_000,"drill":100_000}}))
            .unwrap(),
        );
        assert!(req.tau_escapes(&escape, Some("F.Cu")));
        assert!(req.tau_escapes(&escape, Some("B.Cu")));
    }

    #[test]
    fn tau_accepts_only_a_clean_board_and_says_what_blocks_an_open_net() {
        let clean = json!({"status":"clean","opens":0,"new_errors":{},"pitch_mm":0.1});
        assert_eq!(check_board(&finished(0, &clean)).unwrap(), clean);
        let lying = json!({"status":"incomplete","opens":1});
        assert_eq!(
            check_board(&finished(0, &lying)).unwrap_err().reason,
            Reason::MalformedOutput
        );
        // All joined, with rule errors: the board check after the route
        // judges those, with the owner's overrides in hand.
        let flagged =
            json!({"status":"incomplete","opens":0,"new_errors":{"solder_mask_bridge":9}});
        assert_eq!(check_board(&finished(3, &flagged)).unwrap(), flagged);
        let open = json!({"status":"incomplete","opens":2,"new_errors":{},"stuck":[
            {"net":"D+","missing":1,"walled":false,"pieces":[],"blockers":[
                {"net":"D-","layer":"F.Cu","at":[27.5,24.9],"cells":115}]},
            {"net":"VBUS","missing":1,"walled":true,"pieces":[],"blockers":[]}]});
        let failure = check_board(&finished(3, &open)).unwrap_err();
        assert_eq!(failure.reason, Reason::Rejected);
        assert!(
            failure
                .detail
                .contains("D+ is blocked by D- on F.Cu at (27.5, 24.9) mm")
        );
        assert!(failure.detail.contains("VBUS is shut in"));
        assert!(failure.remediation.contains("route them first"));
        assert_eq!(
            check_board(&finished(5, &json!({"error":"x","exit":5})))
                .unwrap_err()
                .reason,
            Reason::Unsupported
        );
    }

    #[test]
    fn tau_missing_explicit_binary_never_falls_back_to_path() {
        let tools = ToolPaths {
            tau_bin: Some(PathBuf::from("/missing-tau-bin/tau")),
            ..Default::default()
        };
        assert_eq!(
            capability(&tools).failure().unwrap().reason,
            Reason::NotInstalled
        );
    }

    #[test]
    fn tau_requires_both_orientations_and_net_skew() {
        let pair = serde_json::from_value(json!({
            "legs":[
                {"net":"P","connector":"J","primary":"A6","alternate":"B6","tap":["D","1"],"sink":["U","1"]},
                {"net":"N","connector":"J","primary":"A7","alternate":"B7","tap":["D","2"],"sink":["U","2"]}],
            "max_skew_nm":10,"max_uncoupled_nm":20,"min_gap_nm":3,"max_gap_nm":4
        })).unwrap();
        let path = json!({"skew":{"skew_nm":10,"max_skew_nm":10},"max_uncoupled_nm":20,
            "positive_uncoupled_nm":20,"negative_uncoupled_nm":4});
        let mut report = json!({"signals":{"passed":true,"pairs":{"USB_A":path,"USB_B":path}},
            "pair_skew":{"positive":"P","negative":"N","skew_nm":8,"max_skew_nm":10,"passed":true}});
        check_usb(&report, &pair).unwrap();
        report["pair_skew"]["skew_nm"] = json!(11);
        assert!(check_usb(&report, &pair).is_err());
        report["pair_skew"]["skew_nm"] = json!(8);
        report["signals"]["pairs"]["USB_B"] = Value::Null;
        assert!(check_usb(&report, &pair).is_err());
    }
}
