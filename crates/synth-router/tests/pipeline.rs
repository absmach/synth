// SPDX-License-Identifier: Apache-2.0

//! End-to-end coverage of the external-routing pipeline, driven by stub
//! routers.
//!
//! The tests here never invoke FreeRouting or KiCadRoutingTools. They stand
//! in for them with shell scripts that reproduce the behaviours the
//! pipeline has to survive — a clean run, a partial route, a crash, a hang,
//! malformed output, and a router that exits `0` while writing no board.
//! That is deliberate: those are the cases that decide whether a board can
//! reach a fabricator, and they have to be reproducible in CI on a machine
//! with neither engine installed.
//!
//! The stubs stand in for the *engine*, never for the pipeline. The stub
//! receives the same argv the real helper would and writes a real
//! `.kicad_pcb`, so everything downstream — the topology comparison, the
//! union-find connectivity pass, the KiCad DRC gate, the artifact naming,
//! the run record — runs exactly as it does in production.
//!
//! The one thing that cannot be stubbed is KiCad itself. Where `kicad-cli`
//! is absent, the DRC gate reports itself unavailable and the run lands in
//! review rather than in `Routed`, which is the behaviour under test
//! anyway.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use synth_router::{
    ToolPaths,
    contract::{FabricationPolicy, RouteRequest, RouterEngine, RouterLimits},
    result::RouteState,
};

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("synth_router_it_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("scratch dir");
        Self { path }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn write(&self, name: &str, contents: &str) -> PathBuf {
        let path = self.file(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent dir");
        }
        std::fs::write(&path, contents).expect("write fixture");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Tool locations that ignore the machine running the tests: nothing is
/// configured and the conventional KiCadRoutingTools install is not searched,
/// so an "unavailable" expectation cannot turn into a real run.
fn without_router_environment() -> ToolPaths {
    ToolPaths::default()
}

/// Whether a real `kicad-cli` is on `PATH`, which is what a request runs when
/// its tool paths name none (they ignore `KICAD_CLI` here).
fn kicad_cli_available() -> bool {
    synth_router::capability::which("kicad-cli").is_some()
}

// ── Board fixtures ───────────────────────────────────────────────────────────

/// A two-pad net routed end to end: the fully-routed board.
///
/// Written by hand so the reader's tests do not depend on the exporter's
/// output being correct. The reference labels sit clear of the pads, so the
/// silkscreen pass after routing leaves the board as the router wrote it.
const ROUTED_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "SIG")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 20)
    (property "Reference" "R1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 20 20)
    (property "Reference" "R2" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (segment (start 9.175 20) (end 20.825 20) (width 0.25) (layer "F.Cu") (net 1))
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

/// The same board with the connecting track missing: a partial route.
///
/// This is the case a router exit code cannot distinguish from success,
/// and it is the reason connectivity is re-derived from copper.
const PARTIAL_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "SIG")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 20)
    (property "Reference" "R1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 20 20)
    (property "Reference" "R2" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

/// The routed board with a footprint removed: a topology regression.
///
/// Copper that routes perfectly between the pads of a board that has lost a
/// part is still the wrong board, and only a comparison against the
/// baseline catches it.
const MISSING_FOOTPRINT_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "SIG")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 20)
    (property "Reference" "R1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (segment (start 9.175 20) (end 20.825 20) (width 0.25) (layer "F.Cu") (net 1))
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

/// A board carrying copper below the fabrication floor.
const UNDERSIZED_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "SIG")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 20)
    (property "Reference" "R1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 20 20)
    (property "Reference" "R2" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "SIG")))
  (segment (start 9.175 20) (end 20.825 20) (width 0.05) (layer "F.Cu") (net 1))
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

// ── Stub routers ─────────────────────────────────────────────────────────────

/// What a stub engine should do when invoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    /// Write the given board and exit 0.
    Write(&'static str),
    /// Exit 0 and write nothing — the signature "success with no board".
    Silent,
    /// Exit 0 and write the baseline back as the candidate: a stub for boards
    /// built at run time, which a `&'static str` cannot carry.
    CopyBaseline,
    /// Exit non-zero without writing a board.
    Crash,
    /// Exit 0 after writing something that is not a board.
    Malformed,
    /// Sleep far longer than any budget the test sets.
    Hang,
}

struct StubRouter {
    /// Owns the stub script's directory so it is removed with the test.
    _scratch: Scratch,
    command: PathBuf,
}

impl StubRouter {
    /// Build a stub that behaves as requested.
    ///
    /// The script is installed as `python3` on `PATH` for the duration of
    /// the run, because the FreeRouting adapter invokes its helper through
    /// the interpreter. That keeps the production argv — helper, baseline,
    /// candidate, `--jar`, `--java`, … — exactly as it ships.
    fn new(label: &str, behaviour: Behaviour) -> Self {
        let scratch = Scratch::new(label);
        let command = scratch.file("bin/python3");
        std::fs::create_dir_all(command.parent().expect("bin dir")).expect("bin dir");

        let body = script_body(behaviour);
        std::fs::write(&command, body).expect("write stub");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = std::fs::metadata(&command).expect("stat").permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&command, permissions).expect("chmod");
        }
        Self {
            _scratch: scratch,
            command,
        }
    }

    /// The tool locations that make this stub the engine a request runs.
    ///
    /// The stub stands in for the helper's interpreter, so it is named as
    /// the FreeRouting helper Python; the JAR and JVM are the stand-in files
    /// the adapter insists exist. A `kicad-cli` stub installed beside it by
    /// [`install_kicad_stub`] is used for zone fill and DRC; without one the
    /// run uses whatever `kicad-cli` is on `PATH`. Nothing reaches the process
    /// environment, so tests holding different stubs can run side by side.
    fn activate(&self, jar: &Path, java: &Path) -> ToolPaths {
        let kicad_cli = self.command.with_file_name("kicad-cli");
        ToolPaths {
            freerouting_jar: Some(jar.to_path_buf()),
            freerouting_java: Some(java.to_path_buf()),
            freerouting_python: Some(self.command.clone()),
            kicad_cli: kicad_cli.is_file().then_some(kicad_cli),
            ..ToolPaths::default()
        }
    }
}

/// A shell stub that reads the argv a real helper would and acts on it.
///
/// Written as a script rather than compiled so the behaviour under test is
/// readable in one place: the arguments are the production contract, and a
/// stub that hard-coded its own would not test it.
fn script_body(behaviour: Behaviour) -> String {
    let action = match behaviour {
        Behaviour::Write(_) | Behaviour::CopyBaseline => "route",
        Behaviour::Silent => "silent",
        Behaviour::Crash => "crash",
        Behaviour::Malformed => "malformed",
        Behaviour::Hang => "hang",
    };
    // Trailing newlines are trimmed because the heredoc supplies its own:
    // the installed board must be byte-identical to what the router wrote.
    let board = match behaviour {
        Behaviour::Write(board) => board.trim_end(),
        _ => "",
    };
    let copy_baseline = if matches!(behaviour, Behaviour::CopyBaseline) {
        "yes"
    } else {
        ""
    };
    format!(
        r#"#!/bin/sh
# Stub external router. Parses the argv a real helper would:
#   <helper> <baseline> <candidate> --jar <jar> --java <java> ...
# Flag values are skipped, so the last positional really is the board this
# engine must write — and the board it is handed is the baseline, never the
# delivery path.
#
# A value-taking flag has to be listed below. Left out, its *value* is read
# as a positional and becomes the path this stub writes the board to, so the
# candidate never appears and every case fails as a validation failure rather
# than as the argv mismatch it is.
POSITIONAL=""
BASELINE=""
POSITIONAL_COUNT=0
REPORT=""
while [ $# -gt 0 ]; do
  case "$1" in
    --report) REPORT="$2"; shift 2 ;;
    --ses-output|--stats|--passes|--threads|--jar|--java|--binary|--engine-name|--repo|--python|--escalation|--fab-tier|--fab-overrides|--same-net-pad-clearance|--copper-to-edge-clearance-um|--time-limit-s)
      shift 2
      ;;
    --*) shift ;;
    *)
      POSITIONAL_COUNT=$((POSITIONAL_COUNT + 1))
      # The first positional is the helper itself, the second the baseline
      # the engine was handed.
      if [ "$POSITIONAL_COUNT" = 2 ]; then BASELINE="$1"; fi
      POSITIONAL="$1"; shift
      ;;
  esac
done

echo "stub-router argv: $*" >&2
COPY_BASELINE="{copy_baseline}"

if [ -n "$REPORT" ]; then
  printf '{{"router":"stub","jar":"stub-1.0.jar","java_version":"stub-jvm","imported_segments":1,"imported_vias":0,"notes":[]}}' > "$REPORT"
fi

case "{action}" in
  route)
    if [ -n "{copy_baseline}" ]; then
      cp "$BASELINE" "$POSITIONAL"
      exit 0
    fi
    cat > "$POSITIONAL" <<'STUB_BOARD_EOF'
{board}
STUB_BOARD_EOF
    exit 0
    ;;
  silent)
    exit 0
    ;;
  crash)
    echo "stub router: segmentation fault (core dumped)" >&2
    exit 139
    ;;
  malformed)
    printf '(kicad_pcb (version 20260206) (footprint' > "$POSITIONAL"
    exit 0
    ;;
  hang)
    sleep 300
    exit 0
    ;;
esac
"#
    )
}

/// A request wired to a stub engine, with the baseline already preserved.
fn request_for(scratch: &Scratch, timeout_secs: u64, tools: ToolPaths) -> RouteRequest {
    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::Freerouting);
    request.tools = tools;
    request.stem = "demo".to_string();
    request.limits = RouterLimits::default().with_wall_clock(timeout_secs);
    request.policy = FabricationPolicy::default();
    request.input_hash = "test-input-hash".to_string();
    request.profile_name = "jlc-standard".to_string();
    request.preserve_baseline().expect("baseline preserved");
    request
}

/// Stub files standing in for the JAR and JVM the adapter insists exist.
///
/// What is under test is the pipeline's reaction to the engine's
/// behaviour, so the "engine" itself is a file that exists and does
/// nothing. The adapter still has to find it before it will start the
/// helper, which is the part being exercised.
fn stub_engine_files(scratch: &Scratch) -> (PathBuf, PathBuf) {
    let jar = scratch.write("tools/freerouting/freerouting-stub.jar", "stub jar");
    let java = scratch.write("tools/jre25/bin/java", "stub java");
    (jar, java)
}

// ── Tests ────────────────────────────────────────────────────────────────────

/// A board with no components and no nets: the `hello` fixture's shape.
///
/// There is nothing for any engine to route, so the run must not depend on
/// one being installed.
const EMPTY_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

/// A board whose every net ends on one pad: nothing to connect, so nothing
/// to route either.
const SINGLE_PAD_NET_BOARD: &str = r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "ONLY")
  (footprint "Connector:Test"
    (layer "F.Cu") (at 15 15)
    (property "Reference" "J1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd rect (at 0 0) (size 1 1)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "ONLY")))
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#;

fn empty_board_request(board: &str, scratch: &Scratch) -> RouteRequest {
    let path = scratch.write("empty.kicad_pcb", board);
    let mut request = RouteRequest::new(&path, &scratch.path, RouterEngine::KiCadRoutingTools);
    request.stem = "empty".to_string();
    request.limits = RouterLimits::default().with_wall_clock(120);
    request.policy = FabricationPolicy::default();
    request.input_hash = "test-input-hash".to_string();
    request.profile_name = "jlc-standard".to_string();
    request.preserve_baseline().expect("baseline preserved");
    request
}

#[test]
fn a_board_with_nothing_to_route_routes_trivially_without_an_engine() {
    // #98: the empty `hello` board reported `router_unavailable` because no
    // engine had anything to do and the pipeline read "no engine ran" as
    // "the engine is missing". A board with no ratsnest is a completed
    // empty route, whatever engines are installed — and with no `kicad-cli`
    // on this machine the verdict is review, still never "unavailable".
    let _restorer = without_router_environment();
    let scratch = Scratch::new("trivial_empty");
    let request = empty_board_request(EMPTY_BOARD, &scratch);
    let report = synth_router::route(&request);

    assert_ne!(
        report.state,
        RouteState::RouterUnavailable,
        "nothing to route is not a missing engine: {report:?}"
    );
    assert!(
        report.failure.is_none(),
        "a trivial route carries no failure: {report:?}"
    );
    assert_eq!(report.statistics.segments, 0);
    assert_eq!(report.statistics.open_nets, 0);
    let validation = report.validation.as_ref().expect("validation present");
    assert_eq!(validation.connectivity.open.len(), 0);
    assert_eq!(validation.connectivity.unconnected_pads.len(), 0);
    // The delivered board is the board itself, unchanged: an empty route
    // installs nothing new.
    assert_board(&scratch.file("empty.kicad_pcb"), EMPTY_BOARD);
    if kicad_cli_available() {
        // With KiCad present the trivial route is a real verdict with real
        // counts, so the gate sees a DRC result and not an unknown.
        assert_eq!(report.state, RouteState::Routed, "{report:?}");
        assert!(
            validation.kicad_drc.is_some(),
            "a run DRC could perform reports its counts: {report:?}"
        );
    } else {
        assert_eq!(
            report.state,
            RouteState::ReviewRequired,
            "DRC that could not run is review, not a pass: {report:?}"
        );
    }
}

#[test]
fn a_board_whose_nets_are_all_single_pad_needs_no_router() {
    let _restorer = without_router_environment();
    let scratch = Scratch::new("trivial_single_pad");
    let request = empty_board_request(SINGLE_PAD_NET_BOARD, &scratch);
    let report = synth_router::route(&request);
    assert_ne!(
        report.state,
        RouteState::RouterUnavailable,
        "a one-pad net has nothing to reach: {report:?}"
    );
}

#[test]
fn a_clean_route_that_validates_reports_routed() {
    let scratch = Scratch::new("clean");
    let router = StubRouter::new("clean_router", Behaviour::Write(ROUTED_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_eq!(
        report.engine,
        RouterEngine::Freerouting,
        "the report must name the engine that ran"
    );
    assert_eq!(
        report.provenance.engine_version.as_deref(),
        Some("stub-1.0.jar"),
        "the engine's own version has to reach provenance"
    );
    assert!(
        report.provenance.runtime_version.is_some(),
        "the runtime version must be recorded too"
    );
    assert!(
        !report.provenance.command.is_empty(),
        "the exact argv has to be reproducible"
    );
    assert!(report.provenance.settings.contains_key("passes"));
    assert_eq!(
        report.provenance.input_hash, "test-input-hash",
        "the router input hash identifies the board the engine was given"
    );
    assert_eq!(report.statistics.segments, 1);
    assert_eq!(report.statistics.connected_nets, 1);
    assert_eq!(report.statistics.open_nets, 0);

    // A validated candidate is installed over the delivery path; the
    // baseline survives as the record of what was routed.
    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
    assert!(
        !scratch.file("demo.freerouting.kicad_pcb").exists(),
        "the candidate is renamed into place, not left behind"
    );

    assert!(scratch.file("demo.routing.json").is_file());
    assert!(scratch.file("demo.freerouting.log").is_file());
    assert!(
        scratch.file("demo.quality.json").is_file(),
        "the quality verdict is written beside the run record"
    );

    // The run record is the answer every layer reads, so it must say the
    // same thing the returned report says.
    let reread = synth_router::RouteReport::read_from(&scratch.file("demo.routing.json"))
        .expect("run record parses");
    assert_eq!(reread.state, report.state);
    assert_eq!(reread.state.as_str(), report.state.as_str());
    let quality_path = reread
        .artifacts
        .quality_report
        .as_ref()
        .expect("the run record names the quality artifact");
    assert!(quality_path.is_file(), "{quality_path:?}");
    let quality: synth_router::RouteQuality =
        serde_json::from_str(&std::fs::read_to_string(quality_path).expect("quality report reads"))
            .expect("quality report parses");
    assert_eq!(quality.passed, report.is_fabrication_ready());

    // Whether this reaches `routed` depends on KiCad being installed:
    // an unperformed DRC is review, never a pass.
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
        assert!(report.is_fabrication_ready());
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
        assert!(!report.is_fabrication_ready());
    }
}

/// Each portfolio attempt routes in a directory of its own, and KiCad judges it
/// by the project and rules files beside it: those must be the design's, or the
/// attempt is held to KiCad's defaults instead of the board's rules.
#[test]
fn every_portfolio_attempt_is_judged_by_the_designs_own_rules() {
    let scratch = Scratch::new("portfolio_rules");
    let project = scratch.write(
        "demo.kicad_pro",
        r#"{"board":{"design_settings":{"rules":{"min_copper_edge_clearance":0.3}}}}"#,
    );
    let rules = scratch.write("demo.kicad_dru", "(version 1)\n");
    let mut tools = without_router_environment();
    tools.fastroute_bin = Some(scratch.file("no-such-fastroute"));
    let request = request_for(&scratch, 30, tools);

    let _ = synth_router::route_first_routed(&request, &[RouterEngine::Fastroute]);

    for (source, name) in [(&project, "demo.kicad_pro"), (&rules, "demo.kicad_dru")] {
        let copied = scratch.file(&format!("fastroute/{name}"));
        assert_eq!(
            std::fs::read_to_string(&copied).unwrap_or_default(),
            std::fs::read_to_string(source).expect("source"),
            "{} is missing from the attempt's directory",
            copied.display()
        );
    }
}

/// A layout author's placement is routed by the first engine that finishes it.
/// An engine that is not installed is passed over; once one routes the board,
/// the engines after it are not run.
#[test]
fn the_first_engine_that_routes_the_board_wins_and_the_rest_do_not_run() {
    if !kicad_cli_available() {
        // Without KiCad's DRC no attempt can reach `routed`, which is what
        // stops the run; nothing here would be tested.
        return;
    }
    let scratch = Scratch::new("first_routed");
    let router = StubRouter::new("first_routed_router", Behaviour::Write(ROUTED_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let mut tools = router.activate(&jar, &java);
    // FastRoute is named but absent, so it cannot produce a board.
    tools.fastroute_bin = Some(scratch.file("no-such-fastroute"));
    let request = request_for(&scratch, 120, tools);

    let fallback = synth_router::route_first_routed(
        &request,
        &[RouterEngine::Fastroute, RouterEngine::Freerouting],
    );
    assert_eq!(
        fallback.attempts.len(),
        2,
        "FreeRouting runs after an absent FastRoute"
    );
    assert_eq!(fallback.attempts[0].state, RouteState::RouterUnavailable);
    assert_eq!(fallback.winner, RouterEngine::Freerouting);
    assert_eq!(fallback.report().state, RouteState::Routed);

    let first = synth_router::route_first_routed(
        &request,
        &[RouterEngine::Freerouting, RouterEngine::Fastroute],
    );
    assert_eq!(
        first.attempts.len(),
        1,
        "a routed board is not routed again"
    );
    assert_eq!(first.winner, RouterEngine::Freerouting);
}

/// Make a scratch file executable, for stub engines.
#[cfg(unix)]
fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    let mut permissions = std::fs::metadata(path).expect("stat").permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions).expect("chmod");
}

/// A request for `engine`, shaped like [`request_for`] but engine-parameterised.
fn request_for_engine(scratch: &Scratch, engine: RouterEngine, tools: ToolPaths) -> RouteRequest {
    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, engine);
    request.tools = tools;
    request.stem = "demo".to_string();
    request.limits = RouterLimits::default().with_wall_clock(120);
    request.policy = FabricationPolicy::default();
    request.input_hash = "test-input-hash".to_string();
    request.profile_name = "jlc-standard".to_string();
    request.preserve_baseline().expect("baseline preserved");
    request
}

#[test]
fn an_oxitrace_route_that_validates_reports_routed() {
    let scratch = Scratch::new("oxitrace");
    let router = StubRouter::new("oxitrace_router", Behaviour::Write(ROUTED_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let oxt = scratch.write("bin/oxt", "#!/bin/sh\necho 'oxt 0.1.0-stub'\n");
    make_executable(&oxt);
    let mut tools = router.activate(&jar, &java);
    tools.oxitrace_bin = Some(oxt);

    let request = request_for_engine(&scratch, RouterEngine::Oxitrace, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::Oxitrace);
    assert_eq!(
        report.provenance.engine_version.as_deref(),
        Some("oxt 0.1.0-stub"),
        "the binary's own version line has to reach provenance"
    );
    let command = report.provenance.command.join(" ");
    assert!(command.contains("--binary"), "{command}");
    assert!(command.contains("--engine-name oxitrace"), "{command}");
    assert!(
        !command.contains("--fastroute"),
        "no FastRoute switch may reach Oxitrace: {command}"
    );
    assert!(report.provenance.settings.contains_key("deterministic"));
    assert!(
        report
            .provenance
            .settings
            .contains_key("copper_to_edge_clearance_um")
    );
    assert_eq!(report.statistics.segments, 1);
    assert_eq!(report.statistics.open_nets, 0);
    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
    }
}

/// A Trouting stand-in: a Python-shaped script answering `--version` and the
/// capability import probe, and writing `board` (or nothing) to its `-o` path.
fn trouting_stub(scratch: &Scratch, board: Option<&str>) -> PathBuf {
    let write = board.map_or_else(
        || "exit 0\n".to_string(),
        |board| {
            format!(
                "cat > \"$OUT\" <<'STUB_BOARD_EOF'\n{}\nSTUB_BOARD_EOF\nexit 0\n",
                board.trim_end()
            )
        },
    );
    let script = scratch.write(
        "bin/trouting-python",
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"-c\" ]; then exit 0; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo \"Python 3.12.0-stub\"; exit 0; fi\n\
             OUT=\"\"\n\
             PREV=\"\"\n\
             for a in \"$@\"; do if [ \"$PREV\" = \"-o\" ]; then OUT=\"$a\"; fi; PREV=\"$a\"; done\n\
             {write}"
        ),
    );
    make_executable(&script);
    script
}

/// Tool locations pointing at a Trouting checkout holding only its entry point.
fn trouting_tools(scratch: &Scratch, python: PathBuf) -> ToolPaths {
    scratch.write("trouting/trouting.py", "# stub entry point\n");
    ToolPaths {
        trouting_repo: Some(scratch.file("trouting")),
        trouting_python: Some(python),
        ..ToolPaths::default()
    }
}

#[test]
fn a_trouting_route_that_validates_reports_routed() {
    let scratch = Scratch::new("trouting");
    let python = trouting_stub(&scratch, Some(ROUTED_BOARD));
    let tools = trouting_tools(&scratch, python);

    let request = request_for_engine(&scratch, RouterEngine::Trouting, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::Trouting);
    let command = report.provenance.command.join(" ");
    assert!(command.contains("--no-suggest"), "{command}");
    assert!(command.contains("--jobs"), "{command}");
    assert!(command.contains("--max-minutes"), "{command}");
    assert!(report.provenance.settings.contains_key("jobs"));
    assert_eq!(report.statistics.segments, 1);
    assert_eq!(report.statistics.open_nets, 0);
    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
    assert!(
        !scratch.file("demo.trouting.kicad_pcb").exists(),
        "the candidate is renamed into place, not left behind"
    );
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
    }
}

#[test]
fn a_trouting_run_that_writes_no_board_is_a_failure_not_routed() {
    // Trouting exits 0 with its best-effort board; exiting 0 with *no* board
    // is the silent failure the adapter must refuse.
    let scratch = Scratch::new("trouting_silent");
    let python = trouting_stub(&scratch, None);
    let tools = trouting_tools(&scratch, python);

    let request = request_for_engine(&scratch, RouterEngine::Trouting, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::Trouting);
    assert_ne!(report.state, RouteState::Routed);
    let failure = report.failure.expect("a boardless run is a failure");
    assert_eq!(failure.reason, synth_router::RouterFailureReason::NoOutput);
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

/// A pcb-router stand-in: answers `--version`, drafts a minimal plan
/// config, and on `run` writes `board` (or a swapped `assign.json`, or
/// fails the plan step) into the config's output folder.
fn pcb_router_stub(scratch: &Scratch, mode: &str) -> PathBuf {
    let run_body = match mode {
        "plan_fails" => "exit 3\n".to_string(),
        "silent" => String::new(),
        "routed_no_assign" => format!(
            "OUT=$(sed -n 's/.*\"out\": \"\\([^\"]*\\)\".*/\\1/p' \"$2\" | head -1)\n\
             mkdir -p \"$OUT\"\n\
             cat > \"$OUT/routed.kicad_pcb\" <<'STUB_BOARD_EOF'\n{}\nSTUB_BOARD_EOF\n",
            ROUTED_BOARD.trim_end()
        ),
        "swapped" => format!(
            "OUT=$(sed -n 's/.*\"out\": \"\\([^\"]*\\)\".*/\\1/p' \"$2\" | head -1)\n\
             mkdir -p \"$OUT\"\n\
             printf '{{\"U1\":{{\"1\":\"2\"}}}}' > \"$OUT/assign.json\"\n\
             cat > \"$OUT/routed.kicad_pcb\" <<'STUB_BOARD_EOF'\n{}\nSTUB_BOARD_EOF\n",
            ROUTED_BOARD.trim_end()
        ),
        _ => format!(
            "OUT=$(sed -n 's/.*\"out\": \"\\([^\"]*\\)\".*/\\1/p' \"$2\" | head -1)\n\
             mkdir -p \"$OUT\"\n\
             printf '{{}}' > \"$OUT/assign.json\"\n\
             cat > \"$OUT/routed.kicad_pcb\" <<'STUB_BOARD_EOF'\n{}\nSTUB_BOARD_EOF\n",
            ROUTED_BOARD.trim_end()
        ),
    };
    let plan_body = if mode == "plan_fails" {
        "echo 'plan exploded' >&2; exit 3\n"
    } else {
        "printf '{\"board\":\"x\",\"layers\":{\"signal\":[\"F.Cu\",\"B.Cu\"]},\"via\":[0.35,0.2],\"finish\":{\"rounds\":3}}\\n' > \"$4\"\n"
    };
    let script = scratch.write(
        "bin/pcb-router",
        &format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo \"pcb-router 0.1.0a1-stub\"; exit 0; fi\n\
             if [ \"$1\" = \"plan\" ]; then\n{plan_body}exit 0; fi\n\
             if [ \"$1\" = \"run\" ]; then\n{run_body}exit 0; fi\n\
             echo \"stub pcb-router: unknown command $1\" >&2; exit 9\n"
        ),
    );
    make_executable(&script);
    script
}

/// Tool locations pointing at a stub pcb-router and a stub KiCad Python.
fn pcb_router_tools(scratch: &Scratch, mode: &str) -> ToolPaths {
    let bin = pcb_router_stub(scratch, mode);
    let python = scratch.write("bin/pcb-router-python", "#!/bin/sh\nexit 0\n");
    make_executable(&python);
    ToolPaths {
        pcb_router_bin: Some(bin),
        pcb_router_python: Some(python),
        ..ToolPaths::default()
    }
}

#[test]
fn a_pcb_router_route_that_validates_reports_routed() {
    let scratch = Scratch::new("pcb_router");
    let tools = pcb_router_tools(&scratch, "routed");

    let request = request_for_engine(&scratch, RouterEngine::PcbRouter, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::PcbRouter);
    assert_eq!(
        report.provenance.engine_version.as_deref(),
        Some("pcb-router 0.1.0a1-stub")
    );
    let command = report.provenance.command.join(" ");
    assert!(command.contains("run"), "{command}");
    assert!(command.contains("--jobs"), "{command}");
    assert!(report.provenance.settings.contains_key("finish_rounds"));
    assert_eq!(report.statistics.segments, 1);
    assert_eq!(report.statistics.open_nets, 0);
    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
    assert!(
        !scratch.file("demo.pcbrouter.kicad_pcb").exists(),
        "the candidate is renamed into place, not left behind"
    );
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
    }
}

#[test]
fn a_pcb_router_pin_swap_is_refused_before_validation() {
    // The adapter pins the config to no flexible groups, so a candidate
    // whose assign.json still reports a swap is not the board Synth
    // exported; it must be refused, never validated as if it were.
    let scratch = Scratch::new("pcb_router_swapped");
    let tools = pcb_router_tools(&scratch, "swapped");

    let request = request_for_engine(&scratch, RouterEngine::PcbRouter, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::PcbRouter);
    assert_ne!(report.state, RouteState::Routed);
    let failure = report.failure.expect("a swapped candidate is a failure");
    assert_eq!(
        failure.reason,
        synth_router::RouterFailureReason::Unsupported
    );
    assert!(failure.detail.contains("pin swaps"), "{}", failure.detail);
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn a_failing_pcb_router_plan_is_a_failure_not_routed() {
    let scratch = Scratch::new("pcb_router_plan_fails");
    let tools = pcb_router_tools(&scratch, "plan_fails");

    let request = request_for_engine(&scratch, RouterEngine::PcbRouter, tools);
    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::PcbRouter);
    assert_ne!(report.state, RouteState::Routed);
    let failure = report.failure.expect("a failed plan is a failure");
    assert_eq!(failure.reason, synth_router::RouterFailureReason::Crashed);
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

/// Seed a previous run's pcb-router output (routed board + a swapped
/// assign map) into the persistent work directory, as a re-run on the
/// same board would find it.
fn seed_stale_pcb_router_output(request: &RouteRequest) {
    let out = request.work_dir().join("route-out");
    std::fs::create_dir_all(&out).expect("seed dir");
    std::fs::write(out.join("routed.kicad_pcb"), ROUTED_BOARD).expect("seed board");
    std::fs::write(out.join("assign.json"), r#"{"U1":{"1":"2"}}"#).expect("seed assign");
}

#[test]
fn a_silent_pcb_router_run_never_accepts_the_previous_runs_board() {
    // The work directory persists across runs. Without clearing
    // route-out first, a run that writes nothing would copy and
    // validate the previous run's routed board as its own result.
    let scratch = Scratch::new("pcb_router_silent");
    let tools = pcb_router_tools(&scratch, "silent");
    let request = request_for_engine(&scratch, RouterEngine::PcbRouter, tools);
    seed_stale_pcb_router_output(&request);

    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::PcbRouter);
    assert_ne!(report.state, RouteState::Routed);
    let failure = report.failure.expect("a silent run with only stale output");
    assert_eq!(failure.reason, synth_router::RouterFailureReason::NoOutput);
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
    assert!(
        !scratch.file("demo.pcbrouter.kicad_pcb").exists(),
        "the stale candidate must not be installed or left as this run's output"
    );
}

#[test]
fn a_stale_swapped_assign_does_not_block_a_clean_pcb_router_run() {
    // The stale assign.json is cleared with the rest of route-out, so a
    // run that writes a board (and no assign map) is judged on its own
    // output, not refused for the previous run's swaps.
    let scratch = Scratch::new("pcb_router_stale_assign");
    let tools = pcb_router_tools(&scratch, "routed_no_assign");
    let request = request_for_engine(&scratch, RouterEngine::PcbRouter, tools);
    seed_stale_pcb_router_output(&request);

    let report = synth_router::route(&request);

    assert_eq!(report.engine, RouterEngine::PcbRouter);
    assert!(
        report.failure.is_none(),
        "stale assign.json must not fail this run: {:?}",
        report.failure
    );
    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
    }
}

#[test]
fn imported_statistics_follow_the_same_independent_connectivity_as_a_route() {
    let scratch = Scratch::new("imported_counts");
    let request = request_for_engine(&scratch, RouterEngine::Imported, ToolPaths::default());
    let partial = synth_router::route_imported(&request);
    assert_eq!(partial.statistics.open_nets, 1);
    assert_eq!(partial.statistics.open_net_names, ["SIG"]);
    let congestion = partial.congestion_map.as_ref().expect("partial map");
    assert_eq!(congestion.unresolved_nets, ["SIG"]);
    assert!(congestion.columns > 0 && congestion.rows > 0);
    assert_eq!(
        partial.recommended_routing_order,
        congestion.unresolved_nets
    );
    let json: serde_json::Value = serde_json::from_slice(
        &std::fs::read(request.report_path()).expect("imported route report is written"),
    )
    .expect("route report JSON parses");
    assert_eq!(json["congestion_map"]["unresolved_nets"][0], "SIG");
    assert!(json["congestion_map"]["columns"].as_u64().unwrap_or(0) > 0);
    scratch.write("demo.kicad_pcb", ROUTED_BOARD);
    let routed = synth_router::route_imported(&request);
    assert_eq!(routed.statistics.connected_nets, 1);
    assert_eq!(routed.statistics.open_nets, 0);
    assert!(routed.congestion_map.as_ref().is_some_and(|map| {
        map.unresolved_nets.is_empty() && map.cells.iter().any(|cell| cell.segment_count > 0)
    }));
}

#[test]
fn a_partial_route_is_never_reported_as_a_success() {
    // The engine exits 0 and writes a board. The board is routable-looking
    // and is not routed. Only the connectivity pass catches this.
    let scratch = Scratch::new("partial");
    let router = StubRouter::new("partial_router", Behaviour::Write(PARTIAL_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_eq!(report.state, RouteState::ValidationFailed);
    assert!(!report.is_fabrication_ready());
    assert_eq!(report.statistics.open_nets, 1);
    assert_eq!(report.statistics.connected_nets, 0);
    let congestion = report.congestion_map.as_ref().expect("partial route map");
    assert_eq!(congestion.unresolved_nets, ["SIG"]);
    assert!(congestion.columns > 0 && congestion.rows > 0);

    let validation = report.validation.expect("validation ran");
    assert!(
        validation
            .connectivity
            .open
            .iter()
            .any(|open| open.net == "SIG" && open.pad_count == 2),
        "{:?}",
        validation.connectivity.open
    );
    assert!(
        validation
            .blocking_reasons
            .iter()
            .any(|reason| reason.contains("SIG")),
        "{:?}",
        validation.blocking_reasons
    );

    // The un-routed board stays the deliverable: an unvalidated candidate
    // is never promoted.
    assert_eq!(
        std::fs::read_to_string(scratch.file("demo.kicad_pcb")).unwrap(),
        PARTIAL_BOARD
    );
    assert!(
        scratch.file("demo.freerouting.kicad_pcb").is_file(),
        "a rejected candidate is retained for review rather than deleted"
    );
}

#[test]
fn a_router_that_drops_a_footprint_fails_topology() {
    // Every net on this board is routed; the board is still wrong because a
    // part is missing. Connectivity alone would call it clean.
    let scratch = Scratch::new("topology");
    let router = StubRouter::new("topology_router", Behaviour::Write(MISSING_FOOTPRINT_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_eq!(report.state, RouteState::ValidationFailed);
    let validation = report.validation.expect("validation ran");
    assert!(
        validation
            .topology
            .missing_footprints
            .contains(&"R2".to_string()),
        "{:?}",
        validation.topology
    );
    assert!(
        validation
            .blocking_reasons
            .iter()
            .any(|reason| reason.contains("R2")),
        "{:?}",
        validation.blocking_reasons
    );
}

#[test]
fn copper_below_the_fabrication_floor_is_rejected() {
    let scratch = Scratch::new("undersized");
    let router = StubRouter::new("undersized_router", Behaviour::Write(UNDERSIZED_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_eq!(report.state, RouteState::ValidationFailed);
    let validation = report.validation.expect("validation ran");
    assert!(
        !validation.connectivity.undersized_tracks.is_empty(),
        "{:?}",
        validation.connectivity
    );
    assert!(
        validation
            .blocking_reasons
            .iter()
            .any(|reason| reason.contains("fabrication minimum width")),
        "{:?}",
        validation.blocking_reasons
    );
}

#[test]
fn an_engine_that_exits_zero_without_writing_a_board_is_a_failure() {
    // FreeRouting's characteristic failure: a clean exit after routing
    // nothing at all.
    let scratch = Scratch::new("silent");
    let router = StubRouter::new("silent_router", Behaviour::Silent);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_ne!(report.state, RouteState::Routed);
    assert!(!report.is_fabrication_ready());
    assert_eq!(
        report.failure_reason(),
        Some(synth_router::RouterFailureReason::NoOutput)
    );
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn a_crashed_engine_leaves_the_baseline_and_the_log() {
    let scratch = Scratch::new("crash");
    let router = StubRouter::new("crash_router", Behaviour::Crash);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_eq!(
        report.failure_reason(),
        Some(synth_router::RouterFailureReason::Crashed)
    );
    assert_eq!(
        report.failed_stage(),
        Some(synth_router::RouterStage::Route)
    );
    assert!(
        scratch.file("demo.freerouting.log").is_file(),
        "a crashed run must leave something to diagnose it"
    );
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
}

/// A failing KRT route still writes its session log, and the report must name
/// it: the failure's remediation says to inspect the retained log, and a
/// `session_log: null` sends the reader looking for a file the report denies
/// exists.
#[test]
fn a_failed_krt_route_reports_the_session_log_it_wrote() {
    let scratch = Scratch::new("krt_failed_log");
    let repo = scratch.file("krt");
    std::fs::create_dir_all(repo.join("py_router")).expect("fake checkout");
    std::fs::write(repo.join("py_router/route.py"), "").expect("entrypoint");
    // Discovery now verifies the Python dependency preflight script as well
    // as the manifest and compiled router module. The fake interpreter below
    // accepts those probes; provide the same checkout shape a real KRT clone
    // has so this test reaches the simulated route crash.
    std::fs::write(repo.join("py_router/startup_checks.py"), "").expect("startup checks");
    std::fs::write(repo.join("krt_capabilities.py"), "").expect("capability manifest");

    // Discovery probes the checkout before the route: it must answer the
    // version, capability and `grid_router` import probes, then crash as the
    // engine itself.
    let python = scratch.write(
        "bin/krt-python",
        r#"#!/bin/sh
case "${1:-}" in
  -version) echo "Python 3.12.3"; exit 0 ;;
  -c) exit 0 ;;
  *krt_capabilities.py) exit 0 ;;
esac
echo "poured planes for demo"
echo "KRT traceback: grid router crashed" >&2
exit 1
"#,
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&python).expect("stat").permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&python, permissions).expect("chmod");
    }

    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::KiCadRoutingTools);
    request.tools = ToolPaths {
        krt_repo: Some(repo),
        krt_python: Some(python),
        ..without_router_environment()
    };
    let report = synth_router::route(&request);

    let failure = report.failure.as_ref().expect("a failure is recorded");
    assert_eq!(failure.reason, synth_router::RouterFailureReason::Crashed);
    assert_eq!(failure.exit_code, Some(1));

    let log = scratch.file("demo.kicadroutingtools.log");
    assert!(log.is_file(), "the failed run retained a session log");
    assert_eq!(
        report.artifacts.session_log,
        Some(log),
        "the failure report must point at the log it retained"
    );
}

#[test]
fn a_hung_engine_is_killed_at_the_budget() {
    let scratch = Scratch::new("hang");
    let router = StubRouter::new("hang_router", Behaviour::Hang);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let started = std::time::Instant::now();
    let request = request_for(&scratch, 1, tools);
    let report = synth_router::route(&request);
    let elapsed = started.elapsed();
    assert_eq!(
        report.failure_reason(),
        Some(synth_router::RouterFailureReason::Timeout)
    );
    assert!(
        elapsed < std::time::Duration::from_secs(30),
        "the budget must be enforced, not waited out: {elapsed:?}"
    );
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn an_unreadable_candidate_is_reported_as_an_unperformed_check() {
    // A malformed board must not degrade into an empty one: an empty board
    // passes every "is anything missing?" question.
    let scratch = Scratch::new("malformed");
    let router = StubRouter::new("malformed_router", Behaviour::Malformed);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let request = request_for(&scratch, 120, tools);
    let report = synth_router::route(&request);
    assert_ne!(report.state, RouteState::Routed);
    let validation = report.validation.expect("validation was attempted");
    assert!(
        !validation.unavailable_checks.is_empty(),
        "an unreadable board is a check that could not run: {validation:?}"
    );
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn a_label_the_router_left_on_a_pad_is_moved_before_the_board_is_judged() {
    let scratch = Scratch::new("label_on_pad");
    // The stub writes a `'static` board; this one is built once per test run.
    let on_pad: &'static str = Box::leak(
        ROUTED_BOARD
            .replacen(
                r#"(property "Reference" "R1" (at 0 -1.5)"#,
                r#"(property "Reference" "R1" (at 0 -0.5)"#,
                1,
            )
            .into_boxed_str(),
    );
    let router = StubRouter::new("label_on_pad_router", Behaviour::Write(on_pad));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    } else {
        assert_eq!(report.state, RouteState::ReviewRequired);
    }

    // Only R1's label line differs from what the router wrote: the pass is
    // silkscreen only, and it ran on the board the validation judged.
    let delivered = std::fs::read_to_string(scratch.file("demo.kicad_pcb")).expect("delivered");
    let changed: Vec<(&str, &str)> = on_pad
        .lines()
        .zip(delivered.lines())
        .filter(|(written, got)| written != got)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(changed[0].0.contains(r#""R1" (at 0 -0.5)"#), "{changed:?}");
    assert!(changed[0].1.contains(r#""Reference" "R1""#), "{changed:?}");
    assert_eq!(on_pad.lines().count(), delivered.lines().count());
}

#[test]
fn a_rejected_candidate_is_judged_with_its_labels_already_off_the_pads() {
    // The pass runs before the verdict, not after it, so even a board that is
    // rejected and left as review material shows the silkscreen it was judged on.
    let scratch = Scratch::new("label_on_pad_rejected");
    let on_pad: &'static str = Box::leak(
        PARTIAL_BOARD
            .replacen(
                r#"(property "Reference" "R1" (at 0 -1.5)"#,
                r#"(property "Reference" "R1" (at 0 -0.5)"#,
                1,
            )
            .into_boxed_str(),
    );
    let router = StubRouter::new("label_on_pad_rejected_router", Behaviour::Write(on_pad));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    assert_eq!(report.state, RouteState::ValidationFailed);
    let candidate = std::fs::read_to_string(scratch.file("demo.freerouting.kicad_pcb"))
        .expect("the rejected candidate is kept");
    assert!(!candidate.contains(r#""R1" (at 0 -0.5)"#), "{candidate}");
    assert!(candidate.contains(r#""Reference" "R1""#), "{candidate}");
}

#[test]
fn a_run_can_be_retried_after_a_failure_and_succeed() {
    // Recovery has to be idempotent: the same revision, re-run, produces the
    // routed board without any manual cleanup.
    let scratch = Scratch::new("recovery");
    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::Freerouting);
    request.stem = "demo".to_string();
    request.limits = RouterLimits::default().with_wall_clock(120);
    request.profile_name = "jlc-standard".to_string();
    request.preserve_baseline().expect("baseline");

    let (jar, java) = stub_engine_files(&scratch);
    let failing = StubRouter::new("recovery_fail", Behaviour::Crash);
    {
        request.tools = failing.activate(&jar, &java);
        let first = synth_router::route(&request);
        assert!(!first.is_fabrication_ready());
        assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
    }

    let succeeding = StubRouter::new("recovery_ok", Behaviour::Write(ROUTED_BOARD));
    {
        request.tools = succeeding.activate(&jar, &java);
        let second = synth_router::route(&request);
        if kicad_cli_available() {
            assert_eq!(second.state, RouteState::Routed, "{second:?}");
        } else {
            assert_eq!(second.state, RouteState::ReviewRequired, "{second:?}");
        }
    }

    assert_board(&scratch.file("demo.kicad_pcb"), ROUTED_BOARD);
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
}

/// The routed board with a ground pour that the router left unfilled.
fn routed_board_with_zone() -> &'static str {
    static BOARD: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BOARD.get_or_init(build_routed_board_with_zone)
}

fn build_routed_board_with_zone() -> String {
    let zone = r#"  (zone (net 1) (net_name "SIG") (layer "B.Cu") (uuid "zone-1")
    (fill yes (thermal_gap 0.2) (thermal_bridge_width 0.25))
    (polygon (pts (xy 1 1) (xy 29 1) (xy 29 29) (xy 1 29))))
"#;
    let body = ROUTED_BOARD.trim_end().trim_end_matches(')');
    format!("{body}{zone})\n")
}

/// A `kicad-cli` that reports a clean DRC and, when asked to save the board,
/// saves one whose zone is filled -- or fails, or is never expected to be
/// asked. Installed beside the stub engine so it shadows any real KiCad for
/// the one test that holds the environment lock.
fn install_kicad_stub(router: &StubRouter, save: &str) -> PathBuf {
    let marker = router.command.with_file_name("saved-a-board");
    let script = format!(
        r#"#!/bin/sh
[ "$1" = version ] && {{ echo 10.0.0; exit 0; }}
OUT=""; SAVE=0; BOARD=""
while [ $# -gt 0 ]; do
  case "$1" in
    --output) OUT="$2"; shift 2 ;;
    --save-board) SAVE=1; shift ;;
    --format) shift 2 ;;
    --*) shift ;;
    *) BOARD="$1"; shift ;;
  esac
done
printf '{{"violations": [], "unconnected_items": []}}' > "$OUT"
if [ "$SAVE" = 1 ]; then
  touch "{marker}"
  {save}
fi
exit 0
"#,
        marker = marker.display()
    );
    let path = router.command.with_file_name("kicad-cli");
    std::fs::write(&path, script).expect("write kicad stub");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    marker
}

const FILLED_SAVE: &str = r#"cat > "$BOARD" <<'SAVED_EOF'
(kicad_pcb (zone (uuid "zone-1")
  (filled_polygon (layer "B.Cu") (pts (xy 1 1) (xy 29 1) (xy 29 29) (xy 1 29)))))
SAVED_EOF"#;

#[test]
fn a_validated_board_is_delivered_with_its_zones_filled() {
    let scratch = Scratch::new("zonefill");
    let with_zone = routed_board_with_zone();
    let router = StubRouter::new("zonefill_router", Behaviour::Write(with_zone));
    let marker = install_kicad_stub(&router, FILLED_SAVE);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    assert!(marker.exists(), "the zones were never filled");

    let delivered = std::fs::read_to_string(scratch.file("demo.kicad_pcb")).expect("delivered");
    assert_eq!(delivered.matches("(filled_polygon").count(), 1);
    let copper = synth_router::pcb_read::PcbBoard::parse(&delivered).unwrap();
    let measured = &report.validation.as_ref().unwrap().connectivity;
    assert_eq!(measured.reference_planes.len(), 1);
    assert_eq!(
        measured.reference_planes,
        synth_router::validate::plane_coverage(&copper)
    );
    assert_eq!(
        measured.plane_splits,
        synth_router::validate::check_plane_splits(&copper)
    );
    // Only the fill is added: the router's net table and copper are as written.
    assert!(delivered.contains(r#"(net 1 "SIG")"#));
    assert!(delivered.contains("(segment (start 9.175 20)"));
    assert_board(&scratch.file("demo.synth.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn a_board_with_only_some_zones_filled_is_refilled_in_full() {
    let scratch = Scratch::new("zonefill_partial");
    // zone-1 carries a stale fill from before the final routing; zone-2 has none.
    let half_filled = routed_board_with_zone()
        .replace(
            "(polygon (pts (xy 1 1)",
            "(filled_polygon (layer \"B.Cu\") (pts (xy 5 5) (xy 6 5) (xy 6 6)))\n    (polygon (pts (xy 1 1)",
        )
        .trim_end()
        .trim_end_matches(')')
        .to_string()
        + "  (zone (net 1) (net_name \"SIG\") (layer \"B.Cu\") (uuid \"zone-2\")\n    (fill yes)\n    (polygon (pts (xy 1 1) (xy 9 1) (xy 9 9))))\n)\n";
    assert!(
        half_filled.contains("(xy 5 5)"),
        "the stale fill was not injected"
    );
    let router = StubRouter::new(
        "zonefill_partial_router",
        Behaviour::Write(Box::leak(half_filled.into_boxed_str())),
    );
    let marker = install_kicad_stub(
        &router,
        r#"cat > "$BOARD" <<'SAVED_EOF'
(kicad_pcb
  (zone (uuid "zone-1")
    (filled_polygon (layer "B.Cu") (pts (xy 1 1) (xy 29 1) (xy 29 29) (xy 1 29))))
  (zone (uuid "zone-2")
    (filled_polygon (layer "B.Cu") (pts (xy 2 2) (xy 8 2) (xy 8 8)))))
SAVED_EOF"#,
    );
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    assert!(marker.exists(), "a half-filled board was not refilled");

    let delivered = std::fs::read_to_string(scratch.file("demo.kicad_pcb")).expect("delivered");
    assert_eq!(
        delivered.matches("(filled_polygon").count(),
        2,
        "{delivered}"
    );
    assert!(!delivered.contains("(xy 5 5)"), "stale copper survived");
}

/// The island repair needs the filled board, so a fill that fails means pour
/// islands cannot be checked. That is a required check that did not run: the
/// candidate is review-required and the un-routed baseline stays in place,
/// never a routed board delivered unchecked.
#[test]
fn a_fill_that_fails_blocks_the_board_because_islands_cannot_be_checked() {
    let scratch = Scratch::new("zonefill_fail");
    let with_zone = routed_board_with_zone();
    let router = StubRouter::new("zonefill_fail_router", Behaviour::Write(with_zone));
    let marker = install_kicad_stub(&router, "exit 1");
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    assert_eq!(
        report.state,
        RouteState::ReviewRequired,
        "{:?}",
        report.validation
    );
    let validation = report.validation.expect("validation ran");
    assert!(
        validation
            .unavailable_checks
            .iter()
            .any(|check| check.contains("pour island repair did not run")),
        "{:?}",
        validation.unavailable_checks
    );
    assert!(marker.exists());
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
}

#[test]
fn a_garbage_save_is_rejected_and_the_board_is_not_delivered() {
    let scratch = Scratch::new("zonefill_garbage");
    let with_zone = routed_board_with_zone();
    let router = StubRouter::new("zonefill_garbage_router", Behaviour::Write(with_zone));
    let marker = install_kicad_stub(&router, "echo '(not a board' > \"$BOARD\"");
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let report = synth_router::route(&request_for(&scratch, 120, tools));
    assert_eq!(
        report.state,
        RouteState::ReviewRequired,
        "{:?}",
        report.validation
    );
    assert!(marker.exists());
    assert_board(&scratch.file("demo.kicad_pcb"), PARTIAL_BOARD);
    // The rejected save leaves no staged file beside the delivered path.
    let staged: Vec<_> = std::fs::read_dir(&scratch.path)
        .expect("scratch")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("staged") || name.to_ascii_lowercase().ends_with(".tmp"))
        .collect();
    assert!(staged.is_empty(), "staged files were left: {staged:?}");
}

/// Assert that `path` holds `expected`.
///
/// Compared as text: whether the delivered board is byte-identical to what
/// the router wrote is part of the contract, because the candidate that
/// gets installed has to be the one that was validated.
fn assert_board(path: &Path, expected: &str) {
    let actual = std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{} could not be read: {e}", path.display()));
    assert_eq!(
        actual.trim_end(),
        expected.trim_end(),
        "{} does not hold the expected board",
        path.display()
    );
}

#[test]
fn the_input_hash_identifies_the_board_the_engine_was_given() {
    // The router reads the baseline, never the delivery path. Reading the
    // delivery path would let a previous run's copper masquerade as this
    // run's output.
    let scratch = Scratch::new("input_hash");
    let router = StubRouter::new("hash_router", Behaviour::Write(ROUTED_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let mut request = request_for(&scratch, 120, tools);
    request
        .input_hash
        .clone_from(&sha256_of(&request.baseline_path()));
    let baseline_hash = request.input_hash.clone();
    let report = synth_router::route(&request);
    assert_eq!(report.provenance.input_hash, baseline_hash);
    assert_ne!(
        baseline_hash,
        sha256_of(&scratch.file("demo.kicad_pcb")),
        "the recorded input hash must be the baseline, not the routed result"
    );
}

fn sha256_of(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    match std::fs::read(path) {
        Ok(bytes) => {
            let mut out = String::with_capacity(64);
            for byte in Sha256::digest(&bytes) {
                let _ = write!(out, "{byte:02x}");
            }
            out
        }
        Err(_) => "<unreadable>".to_string(),
    }
}

#[test]
fn kicad_routing_tools_reports_a_capability_error_when_no_checkout_is_configured() {
    // The optional engine must fail with a capability error naming what to
    // install — never fall back to FreeRouting, and never report a pass.
    let scratch = Scratch::new("krt_absent");
    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::KiCadRoutingTools);
    request.tools = without_router_environment();
    let report = synth_router::route(&request);

    assert_eq!(report.state, RouteState::RouterUnavailable);
    assert_eq!(
        report.failure_reason(),
        Some(synth_router::RouterFailureReason::CheckoutMissing)
    );
    assert_eq!(report.engine, RouterEngine::KiCadRoutingTools);
    let failure = report.failure.expect("a failure is recorded");
    assert!(
        failure.remediation.contains("kicad-routing-tools-repo"),
        "{}",
        failure.remediation
    );
    assert!(
        report.provenance.command.is_empty(),
        "no engine was started, so no argv should be claimed"
    );
}

#[test]
fn a_directory_without_the_krt_entrypoint_is_not_a_checkout() {
    let scratch = Scratch::new("krt_bogus");
    std::fs::create_dir_all(scratch.file("fake/py_router")).expect("fake checkout");

    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::KiCadRoutingTools);
    request.tools = ToolPaths {
        krt_repo: Some(scratch.file("fake")),
        ..without_router_environment()
    };
    let report = synth_router::route(&request);

    assert_eq!(report.state, RouteState::RouterUnavailable);
    let failure = report.failure.expect("a failure is recorded");
    assert!(
        failure.detail.contains("py_router/route.py"),
        "{}",
        failure.detail
    );
}

#[test]
fn every_engine_reports_its_availability_without_being_run() {
    // Discovery must be cheap and side-effect free: it starts nothing and
    // writes nothing, so it is safe to call before every routing attempt.
    let scratch = Scratch::new("discovery");
    let mut request = RouteRequest::new(
        &scratch.file("board.kicad_pcb"),
        &scratch.path,
        RouterEngine::Freerouting,
    );
    request.tools = without_router_environment();
    let capabilities = synth_router::capability::discover_all(&request);
    assert_eq!(capabilities.len(), RouterEngine::all().len());
    assert_eq!(capabilities[0].engine, RouterEngine::default());
    for capability in &capabilities {
        assert_eq!(capability.available, capability.failure.is_none());
        if !capability.available {
            let failure = capability.failure().expect("unavailable carries a reason");
            assert!(failure.reason.is_unavailable());
            assert!(!failure.remediation.is_empty());
        }
    }
}

#[test]
fn a_second_run_against_the_same_candidate_is_refused_rather_than_racing() {
    // Two routers writing one candidate is silent corruption: both succeed
    // and the last rename wins. The refusal is the fix.
    let scratch = Scratch::new("duplicate");
    let board = scratch.write("demo.kicad_pcb", PARTIAL_BOARD);
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::Freerouting);
    request.tools = without_router_environment();
    request.stem = "demo".to_string();
    request.preserve_baseline().expect("baseline");

    let guard =
        synth_router::process::RunGuard::acquire(request.candidate_path().display().to_string())
            .expect("first run holds the lock");
    let report = synth_router::route(&request);

    assert_eq!(report.state, RouteState::ValidationFailed);
    let failure = report.failure.expect("a failure is recorded");
    assert!(
        failure.detail.contains("already in progress"),
        "{}",
        failure.detail
    );

    drop(guard);
}

/// The CLI binary, when the workspace builds it alongside this test.
fn synth_cli() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("SYNTH_BIN") {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    // `cargo test -p synth-router` does not build the CLI, so the binary is
    // looked up rather than assumed. The workspace-wide run does build it,
    // which is where this actually executes.
    let mut path = std::env::current_exe().ok()?;
    path.pop();
    if path.ends_with("deps") {
        path.pop();
    }
    let candidate = path.join("synth");
    candidate.is_file().then_some(candidate)
}

#[test]
fn the_cli_lists_every_engine_with_the_same_identifiers() {
    // Two surfaces must not disagree about which engines exist. The
    // identifier a caller passes to `synth_route` has to be the one
    // `synth routers` reports, or discovery is useless.
    let Some(synth) = synth_cli() else {
        return;
    };
    let output = Command::new(&synth)
        .arg("routers")
        .output()
        .expect("run synth routers");
    assert!(output.status.success());
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    for engine in RouterEngine::all() {
        assert!(
            combined.contains(engine.as_str()),
            "`synth routers` must mention {}: {combined}",
            engine.as_str()
        );
    }
}

#[test]
fn an_unknown_engine_name_is_refused_rather_than_defaulted() {
    // The single most dangerous behaviour this contract prevents: an
    // unrecognised name silently routing with the default engine.
    assert_eq!(RouterEngine::parse("ngspice"), None);
    assert_eq!(RouterEngine::parse(""), None);
    assert_eq!(
        RouterEngine::parse("kicad-routing-tools"),
        Some(RouterEngine::KiCadRoutingTools)
    );
}

// ── Declared differential pairs (absmach/synth#447) ─────────────────────────

/// A routed board carrying a declared pair's copper: `USB_DP` runs 11.65 mm
/// and `USB_DN` runs `SKEW_MM` mm more, both fully connected. Written in the
/// style of `ROUTED_BOARD` so the verdict under test does not depend on the
/// exporter's output.
fn diff_pair_board(dn_end: &str) -> String {
    diff_pair_board_with(dn_end, "")
}

/// A copper fence beside `USB_DP`, on the side away from its partner, at
/// exactly the clearance the policy allows plus 23 µm: the smallest meander
/// bump (50 µm) would break it, so length tuning has nowhere to put the
/// short half's bumps.
const DP_FENCE: &str = r#"(net 3 "GND")
  (segment (start 10.2 19.6) (end 19.8 19.6) (width 0.25) (layer "F.Cu") (net 3))"#;

fn diff_pair_board_with(dn_end: &str, extra: &str) -> String {
    format!(
        r#"(kicad_pcb
  (version 20260206)
  (generator "synth-eda")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "")
  (net 1 "USB_DP")
  (net 2 "USB_DN")
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 20)
    (property "Reference" "R1" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "USB_DP")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 20 20)
    (property "Reference" "R2" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 1 "USB_DP")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 10 22)
    (property "Reference" "R3" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at -0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 2 "USB_DN")))
  (footprint "Resistor_SMD:R_0603_1608Metric"
    (layer "F.Cu") (at 20 22)
    (property "Reference" "R4" (at 0 -1.5) (layer "F.SilkS"))
    (pad "1" smd roundrect (at 0.825 0) (size 0.8 0.95)
      (layers "F.Cu" "F.Paste" "F.Mask") (net 2 "USB_DN")))
  (segment (start 9.175 20) (end 20.825 20) (width 0.25) (layer "F.Cu") (net 1))
  (segment (start 9.175 22) (end {dn_end} 22) (width 0.25) (layer "F.Cu") (net 2))
  {extra}
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 0) (end 30 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 30 30) (end 0 30) (layer "Edge.Cuts") (width 0.1))
  (gr_line (start 0 30) (end 0 0) (layer "Edge.Cuts") (width 0.1))
)
"#
    )
}

/// The request for a stub run over `board`, with the declared pair carried.
fn diff_pair_request(scratch: &Scratch, board: &str, max_skew_nm: i64) -> RouteRequest {
    let board_path = scratch.write("demo.kicad_pcb", board);
    let mut request = RouteRequest::new(&board_path, &scratch.path, RouterEngine::Freerouting);
    request.stem = "demo".to_string();
    request.limits = RouterLimits::default().with_wall_clock(120);
    request.policy = FabricationPolicy::default();
    request.input_hash = "test-input-hash".to_string();
    request.profile_name = "jlc-standard".to_string();
    request.diff_pairs = vec![synth_router::contract::DiffPairRequest {
        positive: "USB_DP".to_string(),
        negative: "USB_DN".to_string(),
        max_skew_nm: Some(max_skew_nm),
    }];
    request.preserve_baseline().expect("baseline preserved");
    request
}

/// A pair the length tuner cannot bring into its declared budget blocks the
/// release, with a finding naming the pair — in the same verdict pipeline as
/// the return-via blockers, not a silent release (absmach/synth#447).
#[test]
fn a_declared_pair_outside_its_skew_budget_blocks_the_release() {
    let scratch = Scratch::new("skewed-pair");
    // 12.05 mm against 11.65 mm: 0.4 mm of skew on a 0.15 mm budget, with
    // the short half fenced in so tuning cannot close it.
    let board = diff_pair_board_with("21.225", DP_FENCE);
    // The board is built at run time, so the stub copies the baseline back
    // as its candidate: the same copper the request was built from.
    let router = StubRouter::new("skewed_router", Behaviour::CopyBaseline);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let mut request = diff_pair_request(&scratch, &board, 150_000);
    request.tools = tools;
    let report = synth_router::route(&request);
    assert_eq!(report.state, RouteState::ValidationFailed);
    assert!(!report.is_fabrication_ready());
    let validation = report.validation.expect("validation ran");
    let finding = validation
        .blocking_reasons
        .iter()
        .find(|reason| reason.contains("E-SYNTH-DRC-014"))
        .expect("the skew finding must block");
    assert!(finding.contains("pair `USB_DP`/`USB_DN`"), "{finding}");
    assert!(finding.contains("0.400 mm"), "{finding}");
    assert!(finding.contains("0.150 mm"), "{finding}");
    // The unvalidated candidate is retained for review, never installed.
    assert_eq!(
        std::fs::read_to_string(scratch.file("demo.kicad_pcb")).unwrap(),
        board,
        "a blocked board must not be promoted"
    );
}

/// A pair outside its budget with room beside the short half is meandered
/// before validation, and the tuned copper releases (absmach/synth#482).
#[test]
fn a_declared_pair_outside_its_skew_budget_is_tuned_before_release() {
    let scratch = Scratch::new("tuned-pair");
    let board = diff_pair_board("21.225");
    let router = StubRouter::new("tuned_router", Behaviour::CopyBaseline);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let mut request = diff_pair_request(&scratch, &board, 150_000);
    request.tools = tools;
    let report = synth_router::route(&request);
    let tuning = report.length_tuning.as_ref().expect("the pair was tuned");
    assert!(tuning.all_met(), "{tuning:?}");
    let blocking = report
        .validation
        .as_ref()
        .map_or_default(|v| v.blocking_reasons.clone());
    assert!(
        !blocking.iter().any(|r| r.contains("E-SYNTH-DRC-014")),
        "tuned copper must clear the skew rule: {blocking:?}"
    );
    assert_eq!(report.state, RouteState::Routed, "{blocking:?}");
}

/// A pair inside its budget releases exactly as a board without a declared
/// pair does: measured, inside, no finding.
#[test]
fn a_declared_pair_inside_its_skew_budget_releases() {
    let scratch = Scratch::new("matched-pair");
    let board = diff_pair_board("20.825");
    let router = StubRouter::new("matched_router", Behaviour::CopyBaseline);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let mut request = diff_pair_request(&scratch, &board, 150_000);
    request.tools = tools;
    let report = synth_router::route(&request);
    let validation = report.validation.as_ref();
    assert!(
        validation.is_none_or(|v| {
            !v.blocking_reasons
                .iter()
                .any(|reason| reason.contains("E-SYNTH-DRC-014"))
        }),
        "{:?}",
        validation.map(|v| v.blocking_reasons.clone())
    );
    // Whatever the DRC gate says about KiCad's presence, the skew itself
    // contributed nothing blocking.
    if kicad_cli_available() {
        assert_eq!(report.state, RouteState::Routed, "{:?}", report.validation);
    }
}

/// A board with no declared pair is unchanged: the same copper with no
/// `diff_pairs` on the request produces no skew finding at all.
#[test]
fn a_board_without_a_declared_pair_is_unchanged() {
    let scratch = Scratch::new("no-pair");
    let board = diff_pair_board("21.225");
    let router = StubRouter::new("no-pair_router", Behaviour::CopyBaseline);
    let (jar, java) = stub_engine_files(&scratch);
    let tools = router.activate(&jar, &java);

    let board_path = scratch.write("demo.kicad_pcb", &board);
    let mut request = RouteRequest::new(&board_path, &scratch.path, RouterEngine::Freerouting);
    request.stem = "demo".to_string();
    request.limits = RouterLimits::default().with_wall_clock(120);
    request.policy = FabricationPolicy::default();
    request.input_hash = "test-input-hash".to_string();
    request.profile_name = "jlc-standard".to_string();
    request.tools = tools;
    request.preserve_baseline().expect("baseline preserved");
    let report = synth_router::route(&request);
    let no_pair_finding = report.validation.as_ref().is_none_or(|v| {
        !v.blocking_reasons
            .iter()
            .any(|reason| reason.contains("E-SYNTH-DRC-014"))
    });
    assert!(
        no_pair_finding,
        "no declared pair, no skew finding: {:?}",
        report
            .validation
            .as_ref()
            .map(|v| v.blocking_reasons.clone())
    );
}

#[test]
fn candidate_repairs_use_exported_rules_before_independent_validation() {
    let scratch = Scratch::new("repair_rules");
    scratch.write(
        "demo.kicad_pro",
        r#"{"board":{"design_settings":{"rules":{"min_via_diameter":0.46}}},"net_settings":{"classes":[{"clearance":0.25}]}}"#,
    );
    scratch.write("demo.kicad_dru", "(version 1)\n");
    // A previous run's candidate project should neither govern repairs
    // nor be lost when DRC stages the export a second time.
    let stale = scratch.write("demo.freerouting.kicad_pro", "{}");
    let board = PARTIAL_BOARD.replacen(
        "  (gr_line",
        r#"  (via (at 14 12) (size 0.35) (drill 0.2) (layers "F.Cu" "B.Cu") (net 1))
  (gr_line"#,
        1,
    );
    let router = StubRouter::new(
        "repair_rules_router",
        Behaviour::Write(Box::leak(board.into_boxed_str())),
    );
    let (jar, java) = stub_engine_files(&scratch);
    let request = request_for(&scratch, 120, router.activate(&jar, &java));
    let report = synth_router::route(&request);
    // The input deliberately leaves SIG open, so the repaired board remains available.
    assert_eq!(report.state, RouteState::ValidationFailed);
    assert!(report.validation.is_some());
    let text = std::fs::read_to_string(request.candidate_path()).unwrap();
    let repaired = synth_router::pcb_read::PcbBoard::parse(&text).unwrap();
    assert_eq!(repaired.vias[0].size_nm, 460_000);
    assert_eq!(std::fs::read_to_string(stale).unwrap(), "{}");
    assert!(!scratch.file("demo.freerouting.kicad_dru").exists());
}

#[test]
fn incomplete_export_stops_repairs_before_touching_candidate() {
    let scratch = Scratch::new("repair_missing_rules");
    let router = StubRouter::new("missing_rules_router", Behaviour::Write(PARTIAL_BOARD));
    let (jar, java) = stub_engine_files(&scratch);
    let request = request_for(&scratch, 120, router.activate(&jar, &java));
    scratch.write("demo.kicad_pro", "{}");
    let report = synth_router::route(&request);
    let failure = report.failure.expect("incomplete project must fail");
    assert_eq!(failure.reason, synth_router::RouterFailureReason::Io);
    assert!(
        failure
            .detail
            .contains("stage project for candidate repairs")
    );
    assert_board(&request.candidate_path(), PARTIAL_BOARD);
    assert_board(&request.board_path, PARTIAL_BOARD);
}

fn tau_request(scratch: &Scratch, bin: PathBuf) -> Option<RouteRequest> {
    make_executable(&bin);
    let mut request = request_for_engine(
        scratch,
        RouterEngine::Tau,
        ToolPaths {
            tau_bin: Some(bin),
            ..ToolPaths::default()
        },
    );
    // Tau probes KiCad's 10.0 CLI before attempting a project.
    if !synth_router::discover(&request).available {
        return None;
    }
    request.routing_rules = Some(
        serde_json::from_value(serde_json::json!({
            "schema":"synth.routing-rules.v1","layers":2,"return_metric":"per_axis",
            "dielectric_nm":1_530_000,"medium_nm":6_000_000,"via_clearance_nm":200_000,
            "nets":{"GND":{"id":1,"role":"ground"},"SIG":{"id":2,"role":"signal"}}
        }))
        .unwrap(),
    );
    Some(request)
}

#[test]
fn tau_success_claim_cannot_promote_an_open_board() {
    let scratch = Scratch::new("tau_open");
    let bin = scratch.write(
        "bin/tau",
        r#"#!/bin/sh
set -eu
if [ "$1" = --version ]; then echo "tau 0.1-stub"; exit 0; fi
cp "$2" "$4"
echo '{"status":"clean","opens":0,"new_errors":{},"pitch_mm":0.1}'
"#,
    );
    let Some(request) = tau_request(&scratch, bin) else {
        return;
    };
    let report = synth_router::route(&request);
    assert_eq!(report.state, RouteState::ValidationFailed);
    assert_eq!(report.statistics.open_nets, 1);
    assert!(!report.is_fabrication_ready());
    assert_board(&request.board_path, PARTIAL_BOARD);
}

/// An engine that actually started must stop on the calling thread's token.
/// The marker keeps cancellation out of the discovery/version probes.
#[test]
fn tau_cancellation_keeps_the_baseline_and_discards_stale_output() {
    use synth_router::process::{CancelToken, set_ambient_cancel};
    let scratch = Scratch::new("tau_cancel");
    let bin = scratch.write(
        "bin/tau",
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo "tau 0.1-stub"; exit 0; fi
touch "$0.started"
sleep 30
"#,
    );
    let Some(mut request) = tau_request(&scratch, bin) else {
        return;
    };
    request.limits.wall_clock = std::time::Duration::from_secs(8);
    let stale = scratch.write("demo.tau.work/routed/demo.synth.kicad_pcb", ROUTED_BOARD);
    let started = scratch.file("bin/tau.started");
    let token = CancelToken::new();
    set_ambient_cancel(Some(token.clone()));
    let watcher = std::thread::spawn(move || {
        // The second capability probe can take up to 30 seconds on a busy runner.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(35);
        while std::time::Instant::now() < deadline {
            if started.is_file() {
                token.cancel();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("Tau never started");
    });
    let report = synth_router::route(&request);
    set_ambient_cancel(None);
    watcher.join().unwrap();
    assert_eq!(
        report.failure_reason(),
        Some(synth_router::RouterFailureReason::Cancelled)
    );
    assert_eq!(
        std::fs::read_to_string(&request.board_path).unwrap(),
        PARTIAL_BOARD
    );
    assert!(!stale.exists());
    assert!(!request.candidate_path().exists());
}

/// A search that is stuck is ended while Tau runs, not after its time is up.
#[test]
fn tau_is_told_to_end_a_search_that_gets_nowhere() {
    let scratch = Scratch::new("tau_stuck");
    let bin = scratch.write(
        "bin/tau",
        r#"#!/bin/sh
if [ "$1" = --version ]; then echo "tau 0.1-stub"; exit 0; fi
if [ "$1" = --help ]; then echo "tau autoroute [--progress] [--stop-file PATH]"; exit 0; fi
while [ "$1" != --stop-file ]; do shift; done
round=0
while [ ! -e "$2" ] && [ $round -lt 400 ]; do
    round=$((round + 1))
    echo "progress {\"stage\":\"search\",\"round\":$round,\"shared\":5000,\"open\":0}" >&2
    sleep 0.05
done
echo '{"status":"incomplete","opens":1,"new_errors":{},"stuck":[],"stopped":true}'
exit 3
"#,
    );
    let Some(request) = tau_request(&scratch, bin) else {
        return;
    };
    let report = synth_router::route(&request);
    let failure = report.failure.as_ref().expect("the board is not finished");
    assert!(
        failure.detail.contains("search ended early"),
        "{}",
        failure.detail
    );
    let heard = std::fs::read_to_string(scratch.file("demo.tau.work/progress.jsonl")).unwrap();
    let rounds = heard.lines().count();
    assert!((11..100).contains(&rounds), "{rounds} rounds");
    assert_board(&request.board_path, PARTIAL_BOARD);
}

#[test]
fn tau_failure_never_leaves_a_candidate() {
    for mode in ["open", "open_with_board", "invalid", "malformed"] {
        let scratch = Scratch::new(&format!("tau_fail_{mode}"));
        let bin = scratch.write(
            "bin/tau",
            r#"#!/bin/sh
set -eu
if [ "$1" = --version ]; then echo "tau 0.1-stub"; exit 0; fi
if [ "$1" = --help ]; then echo "tau autoroute"; exit 0; fi
echo "$1 $5" >> "$0.attempts"
case "$(cat "$0.mode")" in
    open_with_board) cp "$2" "$4" ;;
    invalid) echo '{"exit":4,"error":"kicad-cli failed"}' >&2; exit 4 ;;
    malformed) cp "$2" "$4"; echo '{}'; exit 0 ;;
esac
echo '{"status":"incomplete","opens":1,"new_errors":{},"stuck":[{"net":"SIG","missing":1,"walled":true,"pieces":[],"blockers":[]}]}'
exit 3
"#,
        );
        let Some(req) = tau_request(&scratch, bin) else {
            return;
        };
        scratch.write("bin/tau.mode", mode);
        let report = synth_router::route(&req);
        // One run with the plan: Tau goes finer and repairs by itself.
        let log = std::fs::read_to_string(scratch.file("bin/tau.attempts")).unwrap();
        assert_eq!(log, "autoroute --plan\n", "{mode}");
        assert_ne!(report.state, RouteState::Routed);
        if mode.starts_with("open") {
            let failure = report.failure.as_ref().expect("failure");
            assert!(failure.detail.contains("SIG is shut in"), "{mode}");
        }
        assert!(!req.candidate_path().exists());
        assert_eq!(
            std::fs::read_to_string(&req.board_path).unwrap(),
            PARTIAL_BOARD
        );
    }
}

/// Live project, no stub. With no through option the only way between
/// the two outer pads is to use each of the three declared barrels.
#[test]
#[ignore = "requires SYNTH_TAU_BIN with span support and KiCad CLI 10.0"]
fn tau_routes_a_micro_buried_blind_chain() {
    let scratch = Scratch::new("tau_hdi");
    let board = scratch.write("chain.kicad_pcb", r#"(kicad_pcb (version 20260206) (generator "test")
 (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (6 "In2.Cu" signal)
  (8 "In3.Cu" signal) (10 "In4.Cu" signal) (2 "B.Cu" signal) (25 "Edge.Cuts" user))
 (gr_rect (start 0 0) (end 12 8) (stroke (width 0.05) (type default)) (fill no)
  (layer "Edge.Cuts") (uuid "00000000-0000-4000-8000-000000000001"))
 (footprint "Test:J1" (layer "F.Cu") (at 2 4) (uuid "00000000-0000-4000-8000-000000000002")
  (property "Reference" "J1" (at 0 0) (layer "F.SilkS") (hide yes))
  (pad "1" smd circle (at 0 0) (size 1 1) (layers "F.Cu") (net "DATA") (uuid "00000000-0000-4000-8000-000000000003"))
  (pad "2" smd circle (at 0 2) (size 1 1) (layers "F.Cu") (net "GND") (uuid "00000000-0000-4000-8000-000000000004")))
 (footprint "Test:J2" (layer "B.Cu") (at 10 4) (uuid "00000000-0000-4000-8000-000000000005")
  (property "Reference" "J2" (at 0 0) (layer "B.SilkS") (hide yes))
  (pad "1" smd circle (at 0 0) (size 1 1) (layers "B.Cu") (net "DATA") (uuid "00000000-0000-4000-8000-000000000006")))
)"#);
    scratch.write(
        "chain.kicad_pro",
        r#"{
      "board":{"design_settings":{"meta":{"version":2},"rules":{
        "min_clearance":0.15,"min_track_width":0.2,"min_via_diameter":0.3,
        "min_through_hole_diameter":0.1,"min_via_annular_width":0.1,
        "min_copper_edge_clearance":0.3,"min_hole_clearance":0.2,
        "min_hole_to_hole":0.25,"min_microvia_diameter":0.3,"min_microvia_drill":0.1}}},
      "net_settings":{"classes":[{"name":"Default","clearance":0.2,"track_width":0.2}],
        "meta":{"version":4},"netclass_patterns":[]}
    }"#,
    );
    scratch.write("chain.kicad_dru", "(version 1)\n");
    let mut request = RouteRequest::new(&board, &scratch.path, RouterEngine::Tau);
    request.use_profile_floor("jlc-hdi", 6);
    request.use_board_layers(6);
    request.ground_nets = vec!["GND".to_string()];
    request.routing_rules = Some(serde_json::from_value(serde_json::json!({
        "schema":"synth.routing-rules.v1","layers":6,"return_metric":"per_axis",
        "dielectric_nm":360_000,"medium_nm":6_000_000,"via_clearance_nm":200_000,
        "nets":{"GND":{"id":1,"role":"ground"},"DATA":{"id":0,"role":"slow","trace_width_nm":200_000}}
    })).unwrap());
    request.tau_span_vias = Some(serde_json::from_value(serde_json::json!({
        "through":false,"types":[
            {"kind":"micro","span":{"from":"F.Cu","to":"In1.Cu","diameter":300_000,"drill":100_000}},
            {"kind":"buried","span":{"from":"In1.Cu","to":"In3.Cu","diameter":400_000,"drill":200_000}},
            {"kind":"blind","span":{"from":"In3.Cu","to":"B.Cu","diameter":400_000,"drill":200_000}}
        ]
    })).unwrap());
    request.preserve_baseline().unwrap();
    let report = synth_router::route(&request);
    assert_eq!(
        report.state,
        RouteState::Routed,
        "{:?} {:?}",
        report.failure,
        report.validation
    );
    assert_eq!(report.statistics.vias, 3);
    let delivered = std::fs::read_to_string(board).unwrap();
    for family in ["micro", "buried", "blind"] {
        assert_eq!(delivered.matches(&format!("(via {family} ")).count(), 1);
    }
}
