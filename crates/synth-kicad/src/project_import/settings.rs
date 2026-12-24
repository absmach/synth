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
use synth_drc::ManufacturerProfile;

use super::ImportReport;

/// The net classes read from a project file.
#[derive(Debug, Default, Clone)]
pub(crate) struct NetClasses {
    pub classes: Vec<ImportedNetClass>,
    /// Net name to class name, as the project assigns them.
    pub assignments: BTreeMap<String, String>,
    /// Net-name patterns and the class each gives, in the project's order.
    patterns: Vec<(String, String)>,
    /// The board's own smallest track, clearance, via and drill, in mm.
    pub minimum: Vec<(&'static str, f64)>,
    /// The project file, for diagnostics.
    file: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ImportedNetClass {
    pub name: String,
    pub trace_width_mm: Option<f64>,
    pub clearance_mm: Option<f64>,
    pub via_diameter_mm: Option<f64>,
    pub via_drill_mm: Option<f64>,
    /// The layers this class floods. Empty for a class with no plane.
    pub plane_layers: Vec<String>,
    /// Whether that plane is a ground.
    pub ground: bool,
}

/// Whether a KiCad net-class pattern names `net`: `*` stands for any run of
/// characters and `?` for one, over the whole name.
fn pattern_names(pattern: &str, net: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let net: Vec<char> = net.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < net.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == net[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, from)) = star {
            p = at + 1;
            n = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// A net class whose via geometry had to be raised to the process floor.
struct RaisedVia {
    profile: String,
    old_diameter_mm: f64,
    old_drill_mm: f64,
    diameter_mm: f64,
    drill_mm: f64,
}

/// Raise a class's effective via pair to the floor of the process that will
/// judge it.
///
/// The import writes no `manufacturer`, so `E-SYNTH-PROCESS-003` judges the
/// result against `jlc-standard`. KiCad's stock net class carries a 0.889 mm
/// via over a 0.635 mm drill, a 0.127 mm annular ring 3 µm under that floor:
/// copied verbatim it is a rule the import's own validator rejects, on a
/// board that may place no via at all. The class is written as the nearest
/// pair the floor plates, and the caller reports the change the way a snapped
/// rotation is reported. A pair already at the floor is left exactly as read.
fn raise_via_to_process_floor(
    diameter_mm: Option<f64>,
    drill_mm: Option<f64>,
) -> Option<RaisedVia> {
    if diameter_mm.is_none() && drill_mm.is_none() {
        return None;
    }
    let profile = ManufacturerProfile::jlc_standard();
    let outer_nm = diameter_mm.map_or(
        synth_ir::NetClass::DEFAULT_VIA_DIAMETER.0,
        synth_geometry::mm_to_nm,
    );
    let hole_nm = drill_mm.map_or(
        synth_ir::NetClass::DEFAULT_VIA_DRILL.0,
        synth_geometry::mm_to_nm,
    );
    let floored_hole = hole_nm.max(profile.min_drill_diameter_nm);
    let floored_outer = outer_nm.max(floored_hole + 2 * profile.min_annular_ring_nm);
    if (floored_outer, floored_hole) == (outer_nm, hole_nm) {
        return None;
    }
    Some(RaisedVia {
        profile: profile.name,
        old_diameter_mm: synth_geometry::nm_to_mm(outer_nm),
        old_drill_mm: synth_geometry::nm_to_mm(hole_nm),
        diameter_mm: synth_geometry::nm_to_mm(floored_outer),
        drill_mm: synth_geometry::nm_to_mm(floored_hole),
    })
}

impl NetClasses {
    /// Give each net the class of the first pattern that names it. A net the
    /// project assigns by name keeps that class.
    pub fn assign_patterns<'a>(
        &mut self,
        nets: &(impl Iterator<Item = &'a str> + Clone),
        report: &mut ImportReport,
    ) {
        for (pattern, class) in std::mem::take(&mut self.patterns) {
            let mut named = false;
            for net in nets.clone().filter(|net| pattern_names(&pattern, net)) {
                named = true;
                self.assignments
                    .entry(net.to_string())
                    .or_insert_with(|| class.clone());
            }
            if !named {
                report.warn_in(
                    &self.file,
                    "W-SYNTH-KICAD-103",
                    "netclass",
                    &class,
                    format!(
                        "netclass pattern `{pattern}` names no net on the board and was not imported; only `*` and `?` are read, not regular expressions"
                    ),
                );
            }
        }
    }

    /// Give `net` a class of its own that floods `layers`. It keeps the
    /// widths and clearance of the class the net was in, so its neighbours
    /// there do not become planes with it.
    pub fn add_plane(&mut self, net: &str, layers: Vec<String>, ground: bool) {
        let base = self
            .assignments
            .get(net)
            .and_then(|name| self.classes.iter().find(|class| class.name == *name))
            .or_else(|| self.classes.iter().find(|class| class.name == "Default"));
        let mut class = base.cloned().unwrap_or(ImportedNetClass {
            name: String::new(),
            trace_width_mm: None,
            clearance_mm: None,
            via_diameter_mm: None,
            via_drill_mm: None,
            plane_layers: Vec::new(),
            ground: false,
        });
        let mut name = format!("{net} plane");
        while self.declared(&name) {
            name.push('_');
        }
        class.name.clone_from(&name);
        class.plane_layers = layers;
        class.ground = ground;
        self.classes.push(class);
        self.assignments.insert(net.to_string(), name);
    }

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
        let mut imported = ImportedNetClass {
            name: name.to_string(),
            trace_width_mm: number("track_width"),
            clearance_mm: number("clearance"),
            via_diameter_mm: number("via_diameter"),
            via_drill_mm: number("via_drill"),
            plane_layers: Vec::new(),
            ground: false,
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
        if let Some(raised) =
            raise_via_to_process_floor(imported.via_diameter_mm, imported.via_drill_mm)
        {
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                name,
                format!(
                    "the netclass via geometry is below the `{}` process floor: `{name}` uses {:.3} mm over a {:.3} mm drill, written as {:.3} mm over {:.3} mm",
                    raised.profile,
                    raised.old_diameter_mm,
                    raised.old_drill_mm,
                    raised.diameter_mm,
                    raised.drill_mm
                ),
            );
            imported.via_diameter_mm = Some(raised.diameter_mm);
            imported.via_drill_mm = Some(raised.drill_mm);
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
    for entry in settings
        .get("netclass_patterns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let text = |key: &str| entry.get(key).and_then(Value::as_str);
        if let (Some(pattern), Some(class)) = (text("pattern"), text("netclass")) {
            out.patterns.push((pattern.to_string(), class.to_string()));
        }
    }
    out.minimum = minimums(&json, &out.classes, &file, report);
    out.file = file;
    out
}

/// Compare the project the import read with the one an export of `source`
/// would write, and report every size that came out smaller or not at all.
///
/// A looser rule shows nowhere else: the board routes and passes its checks,
/// with copper its own project forbids.
pub(crate) fn compare(board: &Path, source: &str, report: &mut ImportReport) {
    let path = board.with_extension("kicad_pro");
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let Ok(before) = serde_json::from_str::<Value>(&text) else {
        return;
    };
    let file = path.display().to_string();
    let parsed = synth_parser::parse(source, &file);
    let Some(ast) = parsed.ast.filter(|_| parsed.diagnostics.is_empty()) else {
        return;
    };
    // The parts do not matter here, so they need not resolve.
    let lowered = synth_ir::lower(&ast, &synth_registry::Registry::default(), &file);
    let Some(design) = lowered.board else {
        return;
    };
    let looser = |before: &Value, after: &Value, keys: &[&str]| -> Vec<String> {
        let mm = |value: &Value, key: &str| value.get(key).and_then(Value::as_f64);
        keys.iter()
            .filter_map(|key| {
                let asked = mm(before, key).filter(|asked| *asked > 0.0)?;
                match mm(after, key) {
                    Some(now) if now > asked - 1e-6 => None,
                    Some(now) => Some(format!("{key} {asked} became {now}")),
                    // What KiCad itself holds a project to that says nothing.
                    None if *key == "min_hole_to_hole" && asked <= 0.25 => None,
                    None => Some(format!("{key} {asked} is not carried")),
                }
            })
            .collect()
    };
    let rules = &before["board"]["design_settings"]["rules"];
    let mut keys = vec![
        "min_clearance",
        "min_track_width",
        "min_via_diameter",
        "min_via_annular_width",
        "min_through_hole_diameter",
        "min_hole_clearance",
        "min_hole_to_hole",
        "min_copper_edge_clearance",
    ];
    if rules["allow_microvias"] == Value::Bool(true) {
        keys.extend(["min_microvia_diameter", "min_microvia_drill"]);
    }
    let exported = crate::export::design_settings(&design);
    let mut found = Vec::new();
    let lost = looser(rules, &exported["design_settings"]["rules"], &keys);
    if !lost.is_empty() {
        found.push(("board rules".to_string(), lost));
    }
    let classes = crate::export::kicad_net_classes(&design);
    let named = |name: &str| -> Option<&Value> {
        let mut all = classes.as_array()?.iter();
        all.find(|class| class["name"] == name)
    };
    let all = &before["net_settings"]["classes"];
    for class in all.as_array().into_iter().flatten() {
        let name = class["name"].as_str().unwrap_or_default();
        // A class that was skipped as a whole has its own warning.
        let Some(after) = named(name) else {
            continue;
        };
        let keys = ["clearance", "track_width", "via_diameter", "via_drill"];
        let lost = looser(class, after, &keys);
        if !lost.is_empty() {
            found.push((format!("netclass {name}"), lost));
        }
    }
    for (what, lost) in found {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "rules",
            &what,
            format!(
                "an export of this design would be held to less than the original board: {}",
                lost.join(", ")
            ),
        );
    }
}

/// The board's own minimums, where they ask for more than the process the
/// import is judged by. KiCad lets a class go below them and reports it only
/// in DRC, so such a minimum is written as the smallest size a class uses.
fn minimums(
    project: &Value,
    classes: &[ImportedNetClass],
    file: &str,
    report: &mut ImportReport,
) -> Vec<(&'static str, f64)> {
    type Of = fn(&ImportedNetClass) -> Option<f64>;
    let process = ManufacturerProfile::jlc_standard();
    let table: [(&'static str, &str, i64, Of); 4] = [
        (
            "trace_width",
            "min_track_width",
            process.min_trace_width_nm,
            |c| c.trace_width_mm,
        ),
        (
            "clearance",
            "min_clearance",
            process.min_copper_clearance_nm,
            |c| c.clearance_mm,
        ),
        (
            "via_diameter",
            "min_via_diameter",
            process.min_via_diameter_nm(),
            |c| c.via_diameter_mm,
        ),
        (
            "via_drill",
            "min_through_hole_diameter",
            process.min_drill_diameter_nm,
            |c| c.via_drill_mm,
        ),
    ];
    let mut out = Vec::new();
    for (name, key, floor_nm, of) in table {
        let rule = &project["board"]["design_settings"]["rules"][key];
        let Some(asked) = rule.as_f64() else {
            continue;
        };
        let least = classes.iter().filter_map(of).fold(asked, f64::min);
        if least < asked {
            report.warn_in(
                file,
                "W-SYNTH-KICAD-103",
                "minimum",
                name,
                format!(
                    "the board's minimum of {asked:.3} mm is more than a net class of its own uses; written as {least:.3} mm"
                ),
            );
        }
        if synth_geometry::mm_to_nm(least) > floor_nm {
            out.push((name, least));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::pattern_names;

    #[test]
    fn a_pattern_covers_the_whole_net_name() {
        assert!(pattern_names("+12V", "+12V"));
        assert!(!pattern_names("+12V", "+12V_IN"));
        assert!(pattern_names("USB_*", "USB_DP"));
        assert!(pattern_names("*_P", "/eth/TX_P"));
        assert!(pattern_names("*a*b", "xaab"));
        assert!(!pattern_names("D?", "D10"));
        assert!(pattern_names("D?*", "D10"));
    }
}
