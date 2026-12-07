// SPDX-License-Identifier: Apache-2.0

//! The `.kicad_pro` settings the board import carries: net classes.
//!
//! KiCad keeps a board's net classes in its project file, not in the
//! `.kicad_pcb`. The import reads what Synth's net-class model can express
//! (width, clearance, via geometry, membership) and reports the rest rather
//! than dropping it.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::ImportReport;

/// The net classes read from a project file.
#[derive(Debug, Default, Clone)]
pub(crate) struct NetClasses {
    pub classes: Vec<ImportedNetClass>,
    /// Net name to class name, as the project assigns them.
    pub assignments: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub(crate) struct ImportedNetClass {
    pub name: String,
    pub trace_width_mm: Option<f64>,
    pub clearance_mm: Option<f64>,
    pub via_diameter_mm: Option<f64>,
    pub via_drill_mm: Option<f64>,
}

impl NetClasses {
    pub fn declared(&self, name: &str) -> bool {
        self.classes.iter().any(|class| class.name == name)
    }
}

/// Read `<board stem>.kicad_pro` beside the board. A missing or unreadable
/// project file is reported and leaves the exporter defaults in place; it is
/// never a reason to refuse the board itself.
pub(crate) fn read(board: &Path, report: &mut ImportReport) -> NetClasses {
    let board_name = report.board_name.clone();
    let path = board.with_extension("kicad_pro");
    if !path.is_file() {
        report.warn(
            "W-SYNTH-KICAD-103",
            "kicad_pro",
            &board_name,
            "no .kicad_pro beside the board; net classes were not imported and the exporter defaults apply",
        );
        return NetClasses::default();
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-103",
                "kicad_pro",
                &board_name,
                format!(
                    "{} could not be read ({e}); net classes were not imported",
                    path.display()
                ),
            );
            return NetClasses::default();
        }
    };
    let json: Value = match serde_json::from_str(&text) {
        Ok(json) => json,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-103",
                "kicad_pro",
                &board_name,
                format!(
                    "{} is not valid JSON ({e}); net classes were not imported",
                    path.display()
                ),
            );
            return NetClasses::default();
        }
    };
    let Some(settings) = json.get("net_settings") else {
        report.warn_in(
            &path.display().to_string(),
            "W-SYNTH-KICAD-103",
            "kicad_pro",
            &board_name,
            "the .kicad_pro carries no net_settings; net classes were not imported",
        );
        return NetClasses::default();
    };
    let file = path.display().to_string();

    let mut out = NetClasses::default();
    let mut diff_pair_classes: Vec<String> = Vec::new();
    let mut unmapped_fields: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for class in settings
        .get("classes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = class.get("name").and_then(Value::as_str) else {
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                &board_name,
                "a net class in the .kicad_pro has no name and was skipped",
            );
            continue;
        };
        let number = |key: &str| class.get(key).and_then(Value::as_f64);
        let imported = ImportedNetClass {
            name: name.to_string(),
            trace_width_mm: number("track_width"),
            clearance_mm: number("clearance"),
            via_diameter_mm: number("via_diameter"),
            via_drill_mm: number("via_drill"),
        };
        if imported.trace_width_mm.is_none()
            && imported.clearance_mm.is_none()
            && imported.via_diameter_mm.is_none()
            && imported.via_drill_mm.is_none()
        {
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                name,
                "the class declares no width, clearance or via geometry Synth can express; it was skipped",
            );
            continue;
        }
        if class.get("diff_pair_width").is_some() || class.get("diff_pair_gap").is_some() {
            diff_pair_classes.push(name.to_string());
        }
        for key in [
            "microvia_diameter",
            "microvia_drill",
            "bus_width",
            "tuning_profile",
        ] {
            let present = class.get(key).is_some_and(|value| match value {
                Value::Null => false,
                Value::String(text) => !text.is_empty(),
                _ => true,
            });
            if present {
                unmapped_fields
                    .entry(key)
                    .or_default()
                    .push(name.to_string());
            }
        }
        out.classes.push(imported);
    }
    if !diff_pair_classes.is_empty() {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "netclass",
            &diff_pair_classes.join(", "),
            "diff-pair width and gap are not mapped: Synth declares a differential pair on a pair of nets, and the board alone does not say which nets form one",
        );
    }
    for (field, classes) in &unmapped_fields {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "netclass",
            field,
            format!(
                "`{field}` is not part of Synth's net-class model; it was not imported for {}",
                classes.join(", ")
            ),
        );
    }

    if let Some(assignments) = settings
        .get("netclass_assignments")
        .and_then(Value::as_object)
    {
        for (net, class) in assignments {
            if let Some(class) = class.as_str() {
                out.assignments.insert(net.clone(), class.to_string());
            }
        }
    }
    let patterns = settings
        .get("netclass_patterns")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    if patterns > 0 {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "netclass",
            &board_name,
            format!(
                "{patterns} netclass pattern(s) are not mapped; classes are assigned per net from netclass_assignments"
            ),
        );
    }
    out
}
