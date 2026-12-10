// SPDX-License-Identifier: Apache-2.0

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

#[derive(Debug, Deserialize)]
struct Matrix {
    schema_version: String,
    board: Vec<BoardSpec>,
}

#[derive(Debug, Deserialize)]
struct BoardSpec {
    id: String,
    path: String,
    class: String,
    status: String,
    /// Empty only on a row with a [`BoardSpec::skip_reason`].
    #[serde(default)]
    expect: String,
    /// Why a declared board is not run yet. A skipped row keeps its place in
    /// the corpus without asserting a verdict nobody has measured.
    #[serde(default)]
    skip_reason: Option<String>,
    /// A Tier-2 part overlay the board ships (a path relative to the board's
    /// directory), passed through `SYNTH_USER_REGISTRY_DIR`. Without it a board whose
    /// parts live only in its own overlay stops at unknown part.
    #[serde(default)]
    user_registry: Option<String>,
    /// The engine that routes this board, when it differs from the run's
    /// `SYNTH_QUALIFY_ROUTER`. A row that needs FreeRouting (a Java 25 JAR)
    /// says so here, so one pin for the whole run cannot send it to the wrong
    /// engine. The same field the earlier runner read.
    #[serde(default)]
    router: Option<String>,
    /// Expected result of the manufacturing stage, which asks a different
    /// question from the source/DRC gate: a board can be electrically sound
    /// and still be unable to produce a fab package. Only consulted when the
    /// run includes `--fab`.
    #[serde(default)]
    expect_fab: Option<String>,
    #[serde(default)]
    expect_source_codes: Vec<String>,
    /// SHA-256 over the board's inputs, as computed by [`fixture_sha256`].
    /// The verdicts above are only meaningful for the fixture they were
    /// measured on, so a board whose source changes must be re-measured.
    #[serde(default)]
    fixture_sha256: String,
    #[serde(default)]
    rationale: String,
}

#[derive(Debug, Serialize)]
struct BoardResult {
    id: String,
    class: String,
    declared_status: String,
    expected: String,
    actual: String,
    /// The source/DRC verdict on its own. Under `--fab` this is what `expect`
    /// is compared against, because `actual` also folds in manufacturing.
    gate: String,
    source: String,
    drc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    manufacturing: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    manufacturing_reason: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    manufacturing_stderr: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    source_codes: Vec<String>,
    fixture_sha256: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    deterministic_artifacts: BTreeMap<String, String>,
    agrees: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    disagreements: Vec<String>,
}

#[derive(Debug, Serialize)]
struct Results {
    schema_version: String,
    matrix_schema_version: String,
    kicad_version: String,
    registry_manifest_sha256: String,
    /// Which engine laid the copper these results describe.
    router: String,
    fab: bool,
    boards: Vec<BoardResult>,
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn load_matrix() -> Matrix {
    let path = workspace_root().join("qualification").join("matrix.toml");
    let text =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    toml::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

fn kicad_version() -> String {
    let binary = std::env::var("KICAD_CLI").unwrap_or_else(|_| "kicad-cli".to_string());
    Command::new(binary)
        .arg("version")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .next()
                .map(|l| l.trim().to_string())
        })
        .unwrap_or_else(|| "not installed".to_string())
}

/// SHA-256 over the registry manifest, so a part edit that changes a board's
/// result is attributable rather than mysterious.
fn registry_manifest_sha256() -> String {
    use std::fmt::Write as _;
    let output = registry_isolation::synth()
        .arg("registry")
        .arg("manifest")
        .current_dir(workspace_root())
        .output()
        .expect("run synth registry manifest");
    if !output.status.success() {
        return "unavailable".to_string();
    }
    let mut out = String::with_capacity(64);
    for byte in <sha2::Sha256 as sha2::Digest>::digest(&output.stdout) {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The files a board is compiled from: the `.synth` source and the layout
/// sidecars beside it (`<stem>.placement.layout.toml`,
/// `<stem>.schematic.layout.toml`), which move parts and so move results.
fn fixture_files(board: &Path) -> Vec<PathBuf> {
    let stem = board
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let sidecar_prefix = format!("{stem}.");
    let mut files = vec![board.to_path_buf()];
    if let Some(dir) = board.parent().and_then(|d| std::fs::read_dir(d).ok()) {
        files.extend(dir.filter_map(Result::ok).map(|e| e.path()).filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&sidecar_prefix) && n.ends_with(".layout.toml"))
        }));
    }
    files.sort();
    files
}

/// SHA-256 over a board's inputs, pinned per row as `fixture_sha256`.
///
/// This is the half of drift detection that can be pinned. The outputs cannot
/// (see [`deterministic_artifacts`]), but the inputs are ours: each file is
/// hashed under its name and length, so renaming, adding or deleting a sidecar
/// moves the hash as surely as editing one.
fn fixture_sha256(board: &Path) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let mut hasher = sha2::Sha256::new();
    for file in fixture_files(board) {
        let bytes = std::fs::read(&file).unwrap_or_else(|e| panic!("read {}: {e}", file.display()));
        let name = file.file_name().unwrap_or_default().to_string_lossy();
        hasher.update(name.as_bytes());
        hasher.update([0]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    let mut out = String::with_capacity(64);
    for byte in hasher.finalize() {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn stage_status(report: &serde_json::Value, stage: &str) -> String {
    report["stages"][stage]["status"]
        .as_str()
        .unwrap_or("absent")
        .to_string()
}

/// The source/DRC verdict, which is what `synth check` reports on its own.
///
/// `synth check` computes its overall status as `source && drc && (!fab ||
/// manufacturing)`, so under `--fab` the overall status answers a different
/// question from the one `expect` asks. A stage that could not run is
/// `unknown`, which is neither a pass nor a failure of the board: reporting it
/// as `fail` collapses "the router was missing" and "the board violates its
/// rules" into one state, and lets a whole matrix declare failure for a reason
/// nobody can act on. `unknown` therefore has its own verdict here.
fn gate_verdict(report: &serde_json::Value) -> String {
    let source = stage_status(report, "source");
    let drc = stage_status(report, "drc");
    // A source failure is a failure even when the DRC never ran: the board
    // has already been judged. `unknown` is for the case where the source is
    // clean (or could not be read) and the DRC could not produce a verdict.
    if source == "unknown" || (source == "pass" && drc == "unknown") {
        "unknown".to_string()
    } else if source == "pass" && drc == "pass" {
        "pass".to_string()
    } else {
        "fail".to_string()
    }
}

fn source_codes(report: &serde_json::Value) -> Vec<String> {
    report["stages"]["source"]["result"]["diagnostics"]
        .as_array()
        .map_or_default(|d| {
            let mut codes: Vec<String> = d
                .iter()
                .filter(|x| x["severity"] == "error" || x["severity"] == "fatal")
                .filter_map(|x| x["code"].as_str().map(str::to_string))
                .collect();
            codes.sort();
            codes.dedup();
            codes
        })
}

/// Artifact hashes for the files that are byte-deterministic, **recorded for
/// attribution and not compared against anything**.
///
/// Two separate reasons nothing is pinned here. `kicad-cli` stamps a per-run
/// timestamp into Gerber headers, so those are not reproducible at all. And
/// the `.kicad_pcb` carries the copper an external routing engine laid, so its
/// hash moves when that engine is upgraded even though no board, part or
/// compiler changed — pinning it would make the gate fail for a reason no
/// reviewer could act on, which is how a gate teaches people to ignore it.
///
/// So these hashes answer "was this the same output as last time?" when a
/// human compares two runs' artifacts; they do not fail the build. What this
/// matrix actually gates on is `expect`, `expect_fab` and
/// `expect_source_codes` — the declared verdicts, compared exactly — and
/// `fixture_sha256`, which pins the inputs those verdicts were measured on.
fn deterministic_artifacts(report: &serde_json::Value) -> BTreeMap<String, String> {
    const STABLE: [&str; 3] = [".kicad_sch", ".kicad_pcb", "bom.csv"];
    report["stages"]["manufacturing"]["artifacts"]
        .as_object()
        .map_or_default(|a| {
            a.iter()
                .filter(|(path, _)| STABLE.iter().any(|s| path.ends_with(s)))
                .filter_map(|(path, hash)| hash.as_str().map(|h| (path.clone(), h.to_string())))
                .collect()
        })
}

/// Why the manufacturing stage failed.
///
/// `synth check` reports the stage's status but not the export's stderr, and
/// an export that bails early — on a part with no real footprint, say — never
/// reaches the evidence report either. So on a failure the export is re-run
/// directly and its complaint recorded, which is the difference between a
/// result a reviewer can act on and one that only says "fail".
fn row_router(spec_router: Option<&str>) -> Option<std::ffi::OsString> {
    spec_router
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("SYNTH_QUALIFY_ROUTER"))
}

fn diagnose_manufacturing(
    root: &Path,
    board: &Path,
    spec_router: Option<&str>,
    spec_user_registry: Option<&str>,
) -> Vec<String> {
    let out = root
        .join("target")
        .join("qualification")
        .join("diagnose")
        .join(board.file_stem().unwrap_or_default());
    let mut command = registry_isolation::synth();
    command
        .arg("export-kicad")
        .arg(board)
        .arg("--out")
        .arg(&out)
        .arg("--gerbers")
        .arg("--drill")
        .arg("--validate-erc");
    // The stage ran with the row's user registry; without it the re-run
    // refuses the board's unverified parts and reports that instead of the
    // manufacturing failure it was meant to explain.
    if let Some(overlay) = spec_user_registry {
        command.env(
            "SYNTH_USER_REGISTRY_DIR",
            board.parent().unwrap_or(root).join(overlay),
        );
    }
    // The same engine the stage used. Without this the re-run falls back to
    // the default, fails for want of a router, and reports that instead of
    // whatever actually went wrong — which is worse than reporting nothing,
    // because it reads like a diagnosis.
    if let Some(router) = row_router(spec_router) {
        command.env("SYNTH_QUALIFY_ROUTER", &router);
        command.arg("--router").arg(router);
    }
    let output = command.current_dir(root).output();
    let Ok(output) = output else {
        return vec!["could not re-run export-kicad".to_string()];
    };
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            // The structural gate prints a header and then one indented line
            // per offending part. Keeping only the header told us a board was
            // refused but never which part did it.
            t.starts_with("error")
                || t.starts_with("warning: UNTRUSTED")
                || t.contains("refusing")
                || t.contains("E-SYNTH-QUAL-")
                || (l.starts_with("  ") && t.contains(": "))
        })
        .map(|l| l.trim().chars().take(300).collect::<String>())
        .take(12)
        .collect()
}

/// The router's own wall clock must not run shorter than the stage budget, or
/// a slow engine is cut off before the stage that waits for it.
fn set_router_budget(command: &mut std::process::Command) {
    let stage_budget: u64 = std::env::var("SYNTH_CHECK_STAGE_BUDGET_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1800);
    let router_budget: u64 = std::env::var("SYNTH_ROUTER_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    command.env(
        "SYNTH_ROUTER_TIMEOUT_SECS",
        stage_budget.max(router_budget).to_string(),
    );
}

#[allow(clippy::too_many_lines)]
fn run_board(spec: &BoardSpec, fab: bool) -> BoardResult {
    let root = workspace_root();
    let board = root.join(&spec.path);
    assert!(
        board.is_file(),
        "{}: {} is not a file",
        spec.id,
        board.display()
    );

    let mut command = registry_isolation::synth();
    command.arg("check").arg(&board).arg("--json");
    if fab {
        command.arg("--fab");
    }
    if let Some(overlay) = &spec.user_registry {
        command.env(
            "SYNTH_USER_REGISTRY_DIR",
            board.parent().unwrap_or(&root).join(overlay),
        );
    }
    // Which engine routes the board. `synth check` defaults to freerouting,
    // which wants a JAR and a JVM; CI installs KiCadRoutingTools and selects
    // it here. This is not a detail: without an engine the DRC stage cannot
    // produce counts at all and reports `unknown`, which is not a pass, so
    // every board's gate fails for a reason that is not about the board.
    // The pin outranks the flag inside `synth`, so the row's engine is set in
    // both places.
    if let Some(router) = row_router(spec.router.as_deref()) {
        command.env("SYNTH_QUALIFY_ROUTER", &router);
        command.arg("--router").arg(router);
    }
    // A dense board's DRC runs a full place-and-route: the six-layer dual-USB
    // board takes about 50s on a release build, well past the 30s default, and
    // a stage that overruns reports `unknown` rather than what it found.
    // Honour an inherited value so CI can raise it further.
    if std::env::var_os("SYNTH_CHECK_STAGE_BUDGET_SECS").is_none() {
        command.env("SYNTH_CHECK_STAGE_BUDGET_SECS", "1800");
    }
    set_router_budget(&mut command);
    let output = command
        .current_dir(&root)
        .output()
        .unwrap_or_else(|e| panic!("{}: run synth check: {e}", spec.id));

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "{}: check must emit JSON: {e}\nstderr:\n{}",
            spec.id,
            String::from_utf8_lossy(&output.stderr)
        )
    });

    let actual = report["status"].as_str().unwrap_or("absent").to_string();
    // `expect` describes the source/DRC gate; `expect_fab` describes the
    // manufacturing stage. Comparing `expect` against the command's overall
    // status would conflate them under `--fab`, where a board declaring
    // `expect = "pass"` and `expect_fab = "fail"` would contradict itself and
    // report a disagreement it had already declared.
    let gate = gate_verdict(&report);
    let codes = source_codes(&report);
    let mut disagreements = Vec::new();

    let fixture = fixture_sha256(&board);
    if fixture != spec.fixture_sha256 {
        disagreements.push(format!(
            "the board's inputs changed since its verdicts were measured \
             (fixture_sha256 is now {fixture})"
        ));
    }

    // "unestablished" means this board has not yet been observed in the
    // reference environment, which is CI with KiCad installed. Several rules —
    // E-SYNTH-PIN-001 among them — only run when footprints are readable, so a
    // result from a machine without KiCad is not a baseline. The observed value
    // is recorded either way; it is just not compared, because asserting a
    // guess is how a gate teaches people to ignore it.
    if spec.expect != "unestablished" && gate != spec.expect {
        disagreements.push(format!(
            "expected the source/DRC gate to {}, it reported {gate}",
            spec.expect
        ));
    }
    // The declared codes are the board's whole error-level source output, not
    // a minimum. A subset check would let an `unsupported` board acquire a new
    // defect and still pass, so long as the ones already written down kept
    // firing — which is the direction this matrix exists to catch. Codes that
    // appear and codes that vanish are both reported, because either means the
    // compiler now says something different about a board nobody re-declared.
    //
    // Only error-level codes are compared. `source_codes` already filters to
    // those, so a new warning does not fail the gate.
    let expected_codes: BTreeSet<&String> = spec.expect_source_codes.iter().collect();
    let observed_codes: BTreeSet<&String> = codes.iter().collect();
    for code in expected_codes.difference(&observed_codes) {
        disagreements.push(format!(
            "expected source diagnostic {code}, which was not reported"
        ));
    }
    for code in observed_codes.difference(&expected_codes) {
        disagreements.push(format!(
            "reported source diagnostic {code}, which the matrix does not declare"
        ));
    }

    let manufacturing = fab.then(|| stage_status(&report, "manufacturing"));
    let mut manufacturing_stderr = Vec::new();
    if let Some(actual_fab) = manufacturing.as_deref() {
        let expected_fab = spec.expect_fab.as_deref().unwrap_or(&spec.expect);
        // "unestablished" means no baseline exists yet for this board's
        // manufacturing stage. The observed value is still recorded, so the
        // next run's artifact says what to write down; it is just not compared,
        // because comparing against a guess is how a gate teaches people to
        // ignore it.
        if expected_fab != "unestablished" && actual_fab != expected_fab {
            disagreements.push(format!(
                "expected the manufacturing stage to {expected_fab}, it reported {actual_fab}"
            ));
        }
        if actual_fab != "pass" {
            manufacturing_stderr = diagnose_manufacturing(
                &root,
                &board,
                spec.router.as_deref(),
                spec.user_registry.as_deref(),
            );
        }
    }

    BoardResult {
        id: spec.id.clone(),
        class: spec.class.clone(),
        declared_status: spec.status.clone(),
        expected: spec.expect.clone(),
        source: stage_status(&report, "source"),
        drc: stage_status(&report, "drc"),
        manufacturing_reason: report["stages"]["manufacturing"]["reason"]
            .as_str()
            .map(str::to_string),
        manufacturing_stderr,
        manufacturing,
        source_codes: codes,
        fixture_sha256: fixture,
        deterministic_artifacts: deterministic_artifacts(&report),
        agrees: disagreements.is_empty(),
        actual,
        gate,
        disagreements,
    }
}

/// The release-blocking matrix.
///
/// Ignored by default: each board runs a full place-and-route, which takes
/// minutes, and the normal test shards should stay fast. CI runs it with
/// `--ignored` in its own job. Use a release build — a debug DRC on a real
/// board takes about ten times as long and overruns the stage budget.
#[test]
#[ignore = "release-gate matrix; run with --ignored in the qualification job"]
fn reference_boards_match_their_declared_qualification() {
    let matrix = load_matrix();
    assert_eq!(
        matrix.schema_version, "synth.qualification.v1",
        "unknown matrix schema"
    );
    assert!(
        matrix.board.len() >= 8,
        "the corpus must cover classes A-D with positive and negative cases, found {}",
        matrix.board.len()
    );

    let fab = std::env::var("SYNTH_QUALIFY_FAB").is_ok();
    let boards: Vec<BoardResult> = matrix
        .board
        .iter()
        .filter(|spec| spec.skip_reason.is_none())
        .map(|spec| run_board(spec, fab))
        .collect();

    let results = Results {
        schema_version: "synth.qualification.results.v1".to_string(),
        matrix_schema_version: matrix.schema_version.clone(),
        kicad_version: kicad_version(),
        registry_manifest_sha256: registry_manifest_sha256(),
        router: std::env::var("SYNTH_QUALIFY_ROUTER")
            .unwrap_or_else(|_| "freerouting (default)".to_string()),
        fab,
        boards,
    };

    let out_dir = workspace_root().join("target").join("qualification");
    std::fs::create_dir_all(&out_dir).expect("create results dir");
    let out_path = out_dir.join("results.json");
    std::fs::write(
        &out_path,
        serde_json::to_string_pretty(&results).expect("serialize results"),
    )
    .expect("write results");
    eprintln!("qualification results: {}", out_path.display());

    for board in &results.boards {
        let classes = ["A", "B", "C", "D"];
        assert!(
            classes.contains(&board.class.as_str()),
            "{}: class {} is outside A-D",
            board.id,
            board.class
        );
        let statuses = ["qualified", "experimental", "unsupported"];
        assert!(
            statuses.contains(&board.declared_status.as_str()),
            "{}: status {} is not one of {statuses:?}",
            board.id,
            board.declared_status
        );
    }

    // A green job means "nothing drifted", not "these boards can be built".
    // Say so in the log, because the declared gaps are the whole reason the
    // class claims are not yet qualified, and a check that reads as success
    // while nine boards cannot produce a fab package is a check people learn
    // to ignore.
    if fab {
        let blocked: Vec<&BoardResult> = results
            .boards
            .iter()
            .filter(|b| b.manufacturing.as_deref().is_some_and(|m| m != "pass"))
            .filter(|b| b.gate == "pass")
            .collect();
        if !blocked.is_empty() {
            eprintln!(
                "declared gap: {} electrically sound board(s) cannot produce a fab package:",
                blocked.len()
            );
            for board in &blocked {
                eprintln!(
                    "  {} (class {}): manufacturing {}",
                    board.id,
                    board.class,
                    board.manufacturing.as_deref().unwrap_or("absent")
                );
            }
        }
    }

    let drifted: Vec<&BoardResult> = results.boards.iter().filter(|b| !b.agrees).collect();
    assert!(
        drifted.is_empty(),
        "the qualification matrix no longer matches reality. Every line below is \
         either a regression or a launch claim that grew without being declared; \
         update qualification/matrix.toml only once you know which.\n{}\nFull results: {}",
        drifted
            .iter()
            .map(|b| format!(
                "  {} (class {}, declared {}): {}",
                b.id,
                b.class,
                b.declared_status,
                b.disagreements.join("; ")
            ))
            .collect::<Vec<_>>()
            .join("\n"),
        out_path.display()
    );
}

/// Cheap enough for the normal shards: the corpus itself has to stay coherent
/// even when nobody runs the boards.
#[test]
fn the_matrix_is_well_formed() {
    let matrix = load_matrix();
    let root = workspace_root();
    let mut seen = std::collections::BTreeSet::new();

    for spec in &matrix.board {
        assert!(
            seen.insert(spec.id.clone()),
            "duplicate board id {}",
            spec.id
        );
        assert!(
            root.join(&spec.path).is_file(),
            "{}: {} does not exist",
            spec.id,
            spec.path
        );
        assert!(
            !spec.rationale.trim().is_empty(),
            "{}: every board needs a rationale, so a later reader knows why it is in the corpus",
            spec.id
        );
        if let Some(reason) = &spec.skip_reason {
            assert!(
                !reason.trim().is_empty(),
                "{}: a skipped row must say why it is not run",
                spec.id
            );
            continue;
        }
        // An edit to a board's source or layout sidecars makes every verdict
        // on its row a claim about a different board. Checked here, in the
        // normal shards, so an accidental fixture change fails on the pull
        // request that made it rather than waiting for the release gate.
        let fixture = fixture_sha256(&root.join(&spec.path));
        assert_eq!(
            spec.fixture_sha256, fixture,
            "{}: the board's inputs no longer match the ones its verdicts were \
             measured on. Re-run the matrix, update expect/expect_fab/\
             expect_source_codes if they moved, then set fixture_sha256 = \"{fixture}\"",
            spec.id
        );
        assert!(
            ["pass", "fail", "unknown", "unestablished"].contains(&spec.expect.as_str()),
            "{}: expect must be pass, fail, unknown or unestablished, found {}",
            spec.id,
            spec.expect
        );
        // Declared `unsupported` is what makes a board a negative test, not
        // `expect = "fail"`. A positive board's gate can fail at DRC with the
        // source stage clean, and then there are no source diagnostics to name.
        if spec.status == "unsupported" {
            assert!(
                !spec.expect_source_codes.is_empty(),
                "{}: a negative test must name the diagnostics it expects, or it \
                 passes for any reason at all",
                spec.id
            );
        }
        if spec.status == "unsupported" {
            assert_eq!(
                spec.expect, "fail",
                "{}: an unsupported board must be a negative test",
                spec.id
            );
        }
        if let Some(fab) = spec.expect_fab.as_deref() {
            assert!(
                ["pass", "fail", "unknown", "unestablished"].contains(&fab),
                "{}: expect_fab must be pass, fail, unknown or unestablished, found {fab}",
                spec.id
            );
            // The manufacturing stage runs whenever the *source* stage passes,
            // not when the whole gate does, so a board whose DRC fails still
            // produces a manufacturing verdict. Only a board that fails at
            // source never reaches it.
            if spec.expect == "fail" && !spec.expect_source_codes.is_empty() {
                assert_eq!(
                    fab, "unknown",
                    "{}: a board that fails the source gate never reaches manufacturing, so expect_fab can only be unknown",
                    spec.id
                );
            }
            if fab == "pass" {
                assert_eq!(
                    spec.expect, "pass",
                    "{}: manufacturing cannot pass unless the gate does",
                    spec.id
                );
            }
        }
    }

    for class in ["A", "B", "C", "D"] {
        assert!(
            matrix.board.iter().any(|b| b.class == class),
            "class {class} has no board in the corpus"
        );
    }
    // A matrix in which nothing can pass cannot tell a regression from a
    // broken environment: that is what happened while the runner silently
    // installed KiCad 9, and every row fell to `fail` for the same reason.
    // At least one measured board must clear the source/DRC gate.
    assert!(
        matrix.board.iter().any(|b| b.expect == "pass"),
        "at least one board must declare expect = \"pass\"; a corpus where every row fails cannot catch a regression"
    );
    // Positive and negative are claims about why a board is in the corpus, so
    // they are read off `status`, not off `expect`.
    assert!(
        matrix.board.iter().any(|b| b.status != "unsupported"),
        "the corpus needs at least one positive case"
    );
    assert!(
        matrix.board.iter().any(|b| b.status == "unsupported"),
        "the corpus needs at least one negative case"
    );
}

/// The Class-B board rows are in the qualification matrix and point at the
/// checked-in board and its evidence (#66, #67).
#[test]
fn the_usb_uart_and_buck_boards_are_matrix_rows() {
    let root = workspace_root();
    let matrix = load_matrix();
    for id in ["usb-uart", "buck"] {
        let row = matrix
            .board
            .iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("{id} is a matrix row"));
        assert_eq!(row.class, "B", "{id}");
        assert!(
            root.join(&row.path).is_file(),
            "{id}: matrix source `{}` exists",
            row.path
        );
        assert!(
            root.join(format!("qualification/class-b/{id}")).is_dir(),
            "{id}: evidence directory exists"
        );
        assert!(!row.rationale.is_empty(), "{id}: rationale");
    }
}
