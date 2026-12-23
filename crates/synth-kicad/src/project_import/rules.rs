// SPDX-License-Identifier: Apache-2.0

//! Custom DRC rules (`.kicad_dru`) mapped onto Synth's net-class model.
//!
//! A KiCad custom rule is scoped by a condition expression. Synth's source
//! has no general condition language; what it does have is a net class with a
//! clearance, a trace width and via geometry. A rule whose whole condition is
//! `A.NetClass == 'NAME'` maps exactly onto that class. Every other rule is
//! reported, never dropped.

use std::collections::BTreeMap;
use std::path::Path;

use synth_drc::pcb_read::parse_sexpr;

use super::ImportReport;
use super::settings::NetClasses;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ClassOverride {
    pub clearance_mm: Option<f64>,
    pub trace_width_mm: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct DrcRules {
    pub overrides: BTreeMap<String, ClassOverride>,
    /// `(rule name, why it could not be mapped)`, in file order.
    pub unmapped: Vec<(String, String)>,
    /// The `.kicad_dru` the rules came from, for the diagnostics.
    pub file: String,
}

/// Read `<board stem>.kicad_dru`. A missing file is normal and quiet; an
/// unreadable one is one unmapped entry.
pub(crate) fn read(board: &Path) -> DrcRules {
    let mut rules = DrcRules::default();
    let path = board.with_extension("kicad_dru");
    rules.file = path.display().to_string();
    if !path.is_file() {
        return rules;
    }
    let Ok(text) = std::fs::read_to_string(&path) else {
        rules.unmapped.push((
            path.display().to_string(),
            "the .kicad_dru could not be read; its rules were not imported".to_string(),
        ));
        return rules;
    };
    // A `.kicad_dru` is a sequence of top-level forms (`(version 1)`, then one
    // `(rule …)` per rule), while the reader parses one root list. Wrapping
    // the file gives it one root without a second parser.
    let wrapped = format!("(kicad_dru_root\n{text}\n)");
    let Ok(root) = parse_sexpr(&wrapped) else {
        rules.unmapped.push((
            path.display().to_string(),
            "the .kicad_dru is not a readable s-expression; its rules were not imported"
                .to_string(),
        ));
        return rules;
    };
    for rule in root.find_all("rule") {
        let name = rule
            .body()
            .first()
            .and_then(synth_drc::pcb_read::Node::as_str)
            .unwrap_or("<unnamed rule>")
            .to_string();
        // One rule can carry several constraints (`clearance` plus
        // `track_width`); each maps on its own. A constraint that does not map
        // is reported, and the others still land.
        let mut constraints: Vec<(String, f64)> = Vec::new();
        let mut unreadable = 0_usize;
        for constraint in rule.find_all("constraint") {
            match constraint_min_mm(constraint) {
                Some(parsed) => constraints.push(parsed),
                None => unreadable += 1,
            }
        }
        if unreadable > 0 {
            rules.unmapped.push((
                name.clone(),
                format!(
                    "{unreadable} constraint(s) have no millimetre minimum Synth can map; those constraints stay in KiCad"
                ),
            ));
        }
        if constraints.is_empty() {
            continue;
        }
        let Some(class) = class_condition(rule) else {
            let kinds: Vec<&str> = constraints.iter().map(|(kind, _)| kind.as_str()).collect();
            rules.unmapped.push((
                name,
                format!(
                    "`{}` is scoped by a condition Synth cannot express as a net class; the rule stays in KiCad",
                    kinds.join("`/`")
                ),
            ));
            continue;
        };
        let mut applied = ClassOverride::default();
        for (kind, min_mm) in constraints {
            match kind.as_str() {
                "clearance" => applied.clearance_mm = Some(min_mm),
                "track_width" => applied.trace_width_mm = Some(min_mm),
                other => rules.unmapped.push((
                    name.clone(),
                    format!(
                        "`{other}` is not part of Synth's net-class model (clearance, trace width, via geometry); the rule stays in KiCad"
                    ),
                )),
            }
        }
        if applied.clearance_mm.is_some() || applied.trace_width_mm.is_some() {
            let entry = rules.overrides.entry(class).or_default();
            if applied.clearance_mm.is_some() {
                entry.clearance_mm = applied.clearance_mm;
            }
            if applied.trace_width_mm.is_some() {
                entry.trace_width_mm = applied.trace_width_mm;
            }
        }
    }
    rules
}

impl DrcRules {
    /// Apply the mappable rules on top of the `.kicad_pro` classes: a custom
    /// rule overrides the class's bulk value, which is what KiCad does.
    pub fn apply(&self, net_classes: &mut NetClasses, report: &mut ImportReport) {
        for (name, rule) in &self.overrides {
            let class = if let Some(class) = net_classes
                .classes
                .iter_mut()
                .find(|class| &class.name == name)
            {
                class
            } else {
                let class = super::settings::ImportedNetClass {
                    name: name.clone(),
                    trace_width_mm: None,
                    clearance_mm: None,
                    via_diameter_mm: None,
                    via_drill_mm: None,
                    plane_layers: Vec::new(),
                    ground: false,
                };
                net_classes.classes.push(class);
                net_classes.classes.last_mut().expect("just pushed")
            };
            if let Some(clearance) = rule.clearance_mm {
                class.clearance_mm = Some(clearance);
            }
            if let Some(width) = rule.trace_width_mm {
                class.trace_width_mm = Some(width);
            }
        }
        for (name, why) in &self.unmapped {
            report.warn_in(
                &self.file,
                "W-SYNTH-KICAD-103",
                "drc_rule",
                name,
                why.clone(),
            );
        }
        for name in self.overrides.keys() {
            if !net_classes.assignments.values().any(|class| class == name) {
                report.warn_in(
                    &self.file,
                    "W-SYNTH-KICAD-103",
                    "drc_rule",
                    name,
                    "no net is assigned to this class, so the imported rule cannot fire; assign the nets in the source or keep the rule in KiCad",
                );
            }
        }
        report.drc_rules = self.overrides.len();
    }
}

/// `(constraint clearance (min 0.45mm))` → `("clearance", 0.45)`.
fn constraint_min_mm(constraint: &synth_drc::pcb_read::Node) -> Option<(String, f64)> {
    let kind = constraint
        .body()
        .first()
        .and_then(synth_drc::pcb_read::Node::as_str)?
        .to_string();
    let min = constraint
        .find("min")
        .and_then(|min| min.body().first())
        .and_then(synth_drc::pcb_read::Node::as_str)?
        .trim_end_matches("mm")
        .parse::<f64>()
        .ok()?;
    Some((kind, min))
}

/// A condition whose whole meaning is `A.NetClass == 'NAME'`.
fn class_condition(rule: &synth_drc::pcb_read::Node) -> Option<String> {
    let condition = rule
        .find("condition")
        .and_then(|condition| condition.body().first())
        .and_then(synth_drc::pcb_read::Node::as_str)?
        .trim();
    let rest = condition.strip_prefix("A.NetClass")?;
    let rest = rest.trim_start().strip_prefix("==")?;
    let rest = rest.trim();
    let class = rest
        .strip_prefix('\'')
        .and_then(|rest| rest.strip_suffix('\''))
        .or_else(|| {
            rest.strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
        })?;
    if class.is_empty() || class.contains('\'') || class.contains('"') {
        return None;
    }
    Some(class.to_string())
}
