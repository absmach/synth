// SPDX-License-Identifier: Apache-2.0

//! The findings a KiCad project had already accepted, carried across.
//!
//! A KiCad project can set a whole check to `ignore` or `warning`. A board
//! with stitching vias under its connectors sets "plated hole inside a
//! courtyard" to ignore, and its designer never sees the thirty findings
//! that check would raise. Synth has no such switch and should not: a switch
//! also hides the next finding, the one nobody looked at.
//!
//! What Synth has is `override`, one statement a finding. So the import asks
//! KiCad what the switched-off check finds on the board as it stands, and
//! writes one override for each. The designer's choice is kept and is now
//! written down; a finding that appears later is not covered by it.
//!
//! Only the checks an owner may override are carried: where parts sit. A
//! project that turns off its clearance or its shorts is not followed.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;
use synth_drc::kicad_cli;
use synth_drc::pcb_read::PcbBoard;

use super::ImportReport;

/// The checks whose findings an `override` may accept.
const CARRIED: &[&str] = &[
    "courtyards_overlap",
    "pth_inside_courtyard",
    "npth_inside_courtyard",
];

/// One finding the KiCad project had accepted by switching its check off.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcceptedFinding {
    /// KiCad's name for the check.
    pub code: String,
    /// The parts the finding is between, by the names the import gave them.
    pub parts: Vec<String>,
    /// What the project had set the check to: `ignore` or `warning`.
    pub project_severity: String,
}

impl AcceptedFinding {
    /// The statement that records it in the imported source.
    pub(crate) fn statement(&self) -> String {
        format!(
            "override \"{}\" \"{}\" \"the KiCad project sets this check to {}\"",
            self.code,
            self.parts.join(" "),
            self.project_severity
        )
    }
}

/// The checks among [`CARRIED`] that the project beside `board` sets below
/// an error, with what it sets each to.
fn downgraded(board: &Path) -> BTreeMap<String, String> {
    let read = || -> Option<Value> {
        let text = std::fs::read_to_string(board.with_extension("kicad_pro")).ok()?;
        serde_json::from_str(&text).ok()
    };
    let Some(project) = read() else {
        return BTreeMap::new();
    };
    let severities = &project["board"]["design_settings"]["rule_severities"];
    CARRIED
        .iter()
        .filter_map(|code| {
            let set = severities.get(*code)?.as_str()?;
            matches!(set, "ignore" | "warning").then(|| ((*code).to_string(), set.to_string()))
        })
        .collect()
}

/// The findings of the downgraded checks in a KiCad DRC report, each between
/// the footprints its items belong to. An item is found by its id in the
/// text of the footprint that holds it, so a pad names its footprint and a
/// footprint the import renamed is known by its new name. A finding with an
/// item that belongs to no footprint is not carried.
fn from_report(
    report: &Value,
    downgraded: &BTreeMap<String, String>,
    board: &PcbBoard,
) -> Vec<AcceptedFinding> {
    let owner = |item: &Value| -> Option<String> {
        let id = item.get("uuid")?.as_str()?;
        if id.len() < 8 {
            return None;
        }
        board
            .footprints
            .iter()
            .find(|footprint| footprint.source.contains(id))
            .map(|footprint| footprint.reference.trim().to_string())
            .filter(|name| !name.is_empty())
    };
    let mut found: Vec<AcceptedFinding> = Vec::new();
    for violation in report["violations"].as_array().into_iter().flatten() {
        let Some(code) = violation["type"].as_str() else {
            continue;
        };
        let Some(set) = downgraded.get(code) else {
            continue;
        };
        let items = violation["items"].as_array().map_or(&[][..], Vec::as_slice);
        let Some(mut parts) = items.iter().map(owner).collect::<Option<Vec<String>>>() else {
            continue;
        };
        parts.sort();
        parts.dedup();
        if parts.is_empty() {
            continue;
        }
        let finding = AcceptedFinding {
            code: code.to_string(),
            parts,
            project_severity: set.clone(),
        };
        if !found.contains(&finding) {
            found.push(finding);
        }
    }
    found.sort_by(|a, b| (&a.code, &a.parts).cmp(&(&b.code, &b.parts)));
    found
}

/// Ask KiCad what the checks the project switched off find on the board, and
/// return one accepted finding for each. The board is checked alone, without
/// its project, so every check runs at its own severity. When KiCad is not
/// there or does not finish, nothing is carried and the report says so: the
/// findings then fail the board later, which is the safe side.
pub(crate) fn read(
    board_path: &Path,
    board: &PcbBoard,
    report: &mut ImportReport,
) -> Vec<AcceptedFinding> {
    let downgraded = downgraded(board_path);
    if downgraded.is_empty() {
        return Vec::new();
    }
    let board_name = report.board_name.clone();
    let checks = downgraded.keys().cloned().collect::<Vec<_>>().join(", ");
    let mut not_carried = |why: String| {
        report.warn(
            "W-SYNTH-KICAD-108",
            "kicad_pro",
            &board_name,
            format!(
                "the KiCad project switches off or downgrades {checks}; its findings were not carried across as overrides because {why}"
            ),
        );
        Vec::new()
    };
    if let Some((_, detail)) = kicad_cli::version_rejection(kicad_cli::version().as_deref()) {
        return not_carried(detail);
    }
    let alone = kicad_cli::ScratchFile::reserve("synth_import_board", "kicad_pcb");
    if let Err(e) = std::fs::copy(board_path, alone.path()) {
        return not_carried(format!("the board could not be copied for the check ({e})"));
    }
    let out = kicad_cli::ScratchFile::reserve("synth_import_drc", "json");
    let args = [
        "pcb",
        "drc",
        "--severity-error",
        "--format",
        "json",
        "--output",
        &out.arg(),
        &alone.arg(),
    ]
    .map(str::to_string);
    let budget = kicad_cli::timeout();
    let run = match kicad_cli::run(&args, budget) {
        Ok(run) => run,
        Err(failure) => return not_carried(failure.detail),
    };
    if run.failure_reason().is_some() {
        return not_carried(run.failure_detail(budget));
    }
    let parsed = std::fs::read_to_string(out.path())
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    let Some(parsed) = parsed else {
        return not_carried("KiCad wrote no report that could be read".to_string());
    };
    from_report(&parsed, &downgraded, board)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOARD: &str = r#"(kicad_pcb (version 20240108) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (footprint "Lib:Via" (layer "F.Cu") (uuid "11111111-aaaa-4aaa-8aaa-000000000001") (at 10 10)
    (property "Reference" "STITCH1" (at 0 0) (layer "F.SilkS") (uuid "11111111-aaaa-4aaa-8aaa-0000000000f1"))
    (pad "1" thru_hole circle (at 0 0) (size 0.6 0.6) (drill 0.3) (layers "*.Cu") (uuid "11111111-aaaa-4aaa-8aaa-0000000000a1")))
  (footprint "Lib:Conn" (layer "F.Cu") (uuid "22222222-bbbb-4bbb-8bbb-000000000002") (at 10 10)
    (property "Reference" "J5" (at 0 0) (layer "F.SilkS") (uuid "22222222-bbbb-4bbb-8bbb-0000000000f2"))
    (pad "1" smd rect (at 2 0) (size 1 1) (layers "F.Cu") (uuid "22222222-bbbb-4bbb-8bbb-0000000000a2")))
  (footprint "Lib:Conn" (layer "F.Cu") (uuid "33333333-cccc-4ccc-8ccc-000000000003") (at 30 10)
    (property "Reference" "J8" (at 0 0) (layer "F.SilkS") (uuid "33333333-cccc-4ccc-8ccc-0000000000f3"))
    (pad "1" smd rect (at 2 0) (size 1 1) (layers "F.Cu") (uuid "33333333-cccc-4ccc-8ccc-0000000000a3")))
)"#;

    fn report() -> Value {
        serde_json::json!({
            "violations": [
                {"type": "pth_inside_courtyard", "severity": "error", "items": [
                    {"description": "PTH pad 1 [GND] of STITCH1", "uuid": "11111111-aaaa-4aaa-8aaa-0000000000a1"},
                    {"description": "Footprint J5", "uuid": "22222222-bbbb-4bbb-8bbb-000000000002"}]},
                {"type": "pth_inside_courtyard", "severity": "error", "items": [
                    {"description": "Footprint J5", "uuid": "22222222-bbbb-4bbb-8bbb-000000000002"},
                    {"description": "PTH pad 1 [GND] of STITCH1", "uuid": "11111111-aaaa-4aaa-8aaa-0000000000a1"}]},
                {"type": "courtyards_overlap", "severity": "error", "items": [
                    {"description": "Footprint J5", "uuid": "22222222-bbbb-4bbb-8bbb-000000000002"},
                    {"description": "Footprint J8", "uuid": "33333333-cccc-4ccc-8ccc-000000000003"}]},
                {"type": "clearance", "severity": "error", "items": [
                    {"description": "Pad 1 of J5", "uuid": "22222222-bbbb-4bbb-8bbb-0000000000a2"},
                    {"description": "Pad 1 of J8", "uuid": "33333333-cccc-4ccc-8ccc-0000000000a3"}]},
                {"type": "pth_inside_courtyard", "severity": "error", "items": [
                    {"description": "Via", "uuid": "99999999-9999-4999-8999-999999999999"},
                    {"description": "Footprint J8", "uuid": "33333333-cccc-4ccc-8ccc-000000000003"}]}
            ]
        })
    }

    /// Only the check the project switched off is carried, one finding a
    /// pair of parts however often KiCad reports it, and a pad is known by
    /// the footprint that holds it.
    #[test]
    fn the_findings_of_a_switched_off_check_are_carried_one_by_one() {
        let mut board = PcbBoard::parse(BOARD).expect("the board reads");
        // The import renames a footprint whose reference is taken twice.
        board.footprints[0].reference = "STITCH1_2".to_string();
        let downgraded =
            BTreeMap::from([("pth_inside_courtyard".to_string(), "ignore".to_string())]);
        let found = from_report(&report(), &downgraded, &board);
        assert_eq!(
            found,
            vec![AcceptedFinding {
                code: "pth_inside_courtyard".to_string(),
                parts: vec!["J5".to_string(), "STITCH1_2".to_string()],
                project_severity: "ignore".to_string(),
            }],
            "the overlap is still an error in the project, a clearance is never carried, and a finding with an item of no footprint is left out"
        );
        assert_eq!(
            found[0].statement(),
            r#"override "pth_inside_courtyard" "J5 STITCH1_2" "the KiCad project sets this check to ignore""#
        );
    }

    /// A project that leaves the checks at error, or has no project file,
    /// carries nothing, and one that turns off a clearance is not followed.
    #[test]
    fn only_a_downgraded_placement_check_is_followed() {
        let dir = std::env::temp_dir().join(format!("synth-accepted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        let board = dir.join("b.kicad_pcb");
        assert!(downgraded(&board).is_empty(), "no project file");
        std::fs::write(
            dir.join("b.kicad_pro"),
            r#"{"board":{"design_settings":{"rule_severities":{
                "courtyards_overlap":"warning","pth_inside_courtyard":"error",
                "npth_inside_courtyard":"ignore","clearance":"ignore","shorting_items":"ignore"}}}}"#,
        )
        .expect("the project file");
        assert_eq!(
            downgraded(&board),
            BTreeMap::from([
                ("courtyards_overlap".to_string(), "warning".to_string()),
                ("npth_inside_courtyard".to_string(), "ignore".to_string()),
            ])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
