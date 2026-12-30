// SPDX-License-Identifier: Apache-2.0

//! Custom DRC rules (`.kicad_dru`) mapped onto Synth's net-class model.
//!
//! A KiCad custom rule is scoped by a condition expression. Synth's source
//! has no general condition language; what it does have is a net class with a
//! clearance, a trace width and via geometry. A rule whose whole condition is
//! `A.NetClass == 'NAME'` maps exactly onto that class. A rule whose whole
//! condition asks whether an item is in one of several named rule areas maps
//! onto an `area` and its limits. Every other rule is reported, never
//! dropped.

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

/// A rule whose whole condition is that an item is in one of the named
/// areas: `A.intersectsArea('X') || A.intersectsArea('Y')`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AreaRule {
    /// The rule's name.
    pub name: String,
    /// The areas the condition names, in the order written.
    pub areas: Vec<String>,
    /// The limits the rule states, by the name a `limits` block gives each,
    /// in mm.
    pub limits: Vec<(&'static str, f64)>,
}

/// The constraints of a rule on an area that Synth has an area limit for.
const AREA_LIMITS: [(&str, &str); 5] = [
    ("clearance", "min_clearance"),
    ("hole_size", "min_drill"),
    ("via_diameter", "min_via_diameter"),
    ("track_width", "min_trace_width"),
    ("annular_width", "min_annular_ring"),
];

#[derive(Debug, Default)]
pub(crate) struct DrcRules {
    pub overrides: BTreeMap<String, ClassOverride>,
    /// The rules on named areas, in file order.
    pub area_rules: Vec<AreaRule>,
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
        if let Some(condition) = condition(rule).filter(|condition| asks_about_an_area(condition)) {
            read_area_rule(rule, &name, condition, &mut rules);
            continue;
        }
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

/// Whether the condition tests an item against a named area anywhere in it.
fn asks_about_an_area(condition: &str) -> bool {
    ["intersectsArea", "enclosedByArea", "insideArea"]
        .iter()
        .any(|test| condition.contains(test))
}

/// The area an area test names: `A.intersectsArea('X')`, the same on `B`,
/// and `enclosedByArea` or the older `insideArea` in its place.
fn area_test(term: &str) -> Option<String> {
    let term = term.trim();
    let rest = term
        .strip_prefix("A.")
        .or_else(|| term.strip_prefix("B."))?;
    let rest = ["intersectsArea", "enclosedByArea", "insideArea"]
        .iter()
        .find_map(|test| rest.strip_prefix(test))?;
    let inner = rest.trim().strip_prefix('(')?.strip_suffix(')')?.trim();
    let area = inner
        .strip_prefix('\'')
        .and_then(|inner| inner.strip_suffix('\''))
        .or_else(|| {
            inner
                .strip_prefix('"')
                .and_then(|inner| inner.strip_suffix('"'))
        })?;
    (!area.is_empty() && !area.contains(['\'', '"', '(', ')'])).then(|| area.to_string())
}

/// A rule that asks about an area. It maps where its whole condition is area
/// tests joined by `||`, it applies on every layer and reports as an error,
/// and it has at least one constraint Synth has an area limit for. Each part
/// that does not map is reported by name.
fn read_area_rule(
    rule: &synth_drc::pcb_read::Node,
    name: &str,
    condition: &str,
    rules: &mut DrcRules,
) {
    let mut refuse = |why: String| rules.unmapped.push((name.to_string(), why));
    let mut areas: Vec<String> = Vec::new();
    for term in condition.split("||") {
        let Some(area) = area_test(term) else {
            refuse(format!(
                "the condition has a part that is not a test of a named area joined by `||`: `{}`; Synth cannot express it, so the rule was not imported and stays in KiCad",
                term.trim()
            ));
            return;
        };
        if !areas.contains(&area) {
            areas.push(area);
        }
    }
    // A rule held to some layers, or one that only warns, would become a
    // limit on every layer that fails the board: not what the rule says.
    for clause in ["layer", "severity"] {
        let Some(value) = rule
            .find(clause)
            .and_then(|clause| clause.body().first())
            .and_then(synth_drc::pcb_read::Node::as_str)
        else {
            continue;
        };
        if clause == "severity" && value == "error" {
            continue;
        }
        refuse(format!(
            "the rule is held to `({clause} {value})`, which an area's limits cannot say; the rule was not imported and stays in KiCad"
        ));
        return;
    }
    let mut limits: Vec<(&'static str, f64)> = Vec::new();
    let mut left_out: Vec<String> = Vec::new();
    for constraint in rule.find_all("constraint") {
        let kind = constraint
            .body()
            .first()
            .and_then(synth_drc::pcb_read::Node::as_str)
            .unwrap_or("<unnamed constraint>");
        let limit = AREA_LIMITS
            .iter()
            .find(|(known, _)| *known == kind)
            .map(|(_, limit)| *limit);
        match (limit, constraint_min_mm(constraint)) {
            (Some(limit), Some((_, min_mm))) if min_mm > 0.0 => {
                limits.retain(|(known, _)| *known != limit);
                limits.push((limit, min_mm));
                for bound in ["max", "opt"] {
                    if constraint.find(bound).is_some() {
                        left_out.push(format!("the `{bound}` of `{kind}`"));
                    }
                }
            }
            (Some(_), _) => left_out.push(format!("`{kind}`, which states no minimum")),
            (None, _) => left_out.push(format!("`{kind}`")),
        }
    }
    if !left_out.is_empty() {
        let kept = if limits.is_empty() {
            "the rule was not imported and stays in KiCad"
        } else {
            "the rest of the rule was imported"
        };
        refuse(format!(
            "an area's limits cannot say {}; {kept}",
            left_out.join(", ")
        ));
    }
    if limits.is_empty() {
        return;
    }
    rules.area_rules.push(AreaRule {
        name: name.to_string(),
        areas,
        limits,
    });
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
    let condition = condition(rule)?;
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

/// The rule's condition, as written between its quotes.
fn condition(rule: &synth_drc::pcb_read::Node) -> Option<&str> {
    Some(
        rule.find("condition")
            .and_then(|condition| condition.body().first())
            .and_then(synth_drc::pcb_read::Node::as_str)?
            .trim(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_text(text: &str) -> DrcRules {
        let dir = std::env::temp_dir().join(format!(
            "synth-area-rules-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        std::fs::write(dir.join("b.kicad_dru"), text).expect("the rules are written");
        let rules = read(&dir.join("b.kicad_pcb"));
        let _ = std::fs::remove_dir_all(&dir);
        rules
    }

    /// The rule a board relaxes its limits under a ball grid with: every
    /// constraint maps, for both areas the condition names.
    #[test]
    fn a_rule_on_named_areas_gives_those_areas_its_limits() {
        let rules = read_text(
            "(version 1)\n(rule \"clearance_under_fpga\"\n\t(constraint clearance (min 0.1mm) )\n\t(constraint hole_size (min 0.2mm) )\n\t(constraint via_diameter (min 0.4mm) )\n\t(condition \"A.intersectsArea('underFPGA') || A.intersectsArea('underDDR')\" )\n)\n",
        );
        assert_eq!(
            rules.area_rules,
            [AreaRule {
                name: "clearance_under_fpga".to_string(),
                areas: vec!["underFPGA".to_string(), "underDDR".to_string()],
                limits: vec![
                    ("min_clearance", 0.1),
                    ("min_drill", 0.2),
                    ("min_via_diameter", 0.4)
                ],
            }]
        );
        assert!(rules.unmapped.is_empty(), "{:?}", rules.unmapped);
        assert!(rules.overrides.is_empty());
    }

    /// Either item of a pair, and an item enclosed by the area, are the same
    /// family; the area is named once.
    #[test]
    fn the_condition_may_test_either_item_and_enclosure() {
        let rules = read_text(
            "(rule \"fan-out U1\"\n  (constraint clearance (min 0.09mm))\n  (constraint track_width (min 0.09mm))\n  (constraint annular_width (min 0.075mm))\n  (condition \"A.intersectsArea('fan-out U1') || B.intersectsArea('fan-out U1') || A.enclosedByArea('fan-out U1')\"))",
        );
        assert_eq!(rules.area_rules.len(), 1, "{:?}", rules.unmapped);
        assert_eq!(rules.area_rules[0].areas, ["fan-out U1"]);
        assert_eq!(
            rules.area_rules[0].limits,
            [
                ("min_clearance", 0.09),
                ("min_trace_width", 0.09),
                ("min_annular_ring", 0.075)
            ]
        );
    }

    /// A part of such a rule that an area cannot say is named in the report,
    /// and what can be said is still imported.
    #[test]
    fn what_an_area_cannot_say_is_reported_by_name() {
        let rules = read_text(
            "(rule \"mixed\"\n  (constraint clearance (min 0.1mm))\n  (constraint track_width (min 0.1mm) (opt 0.15mm))\n  (constraint diff_pair_gap (min 0.1mm))\n  (condition \"A.intersectsArea('X')\"))\n\
             (rule \"and more\"\n  (constraint hole_size (min 0.2mm))\n  (condition \"A.Type == 'Via' && A.enclosedByArea('X')\"))\n\
             (rule \"outer only\"\n  (layer outer)\n  (constraint clearance (min 0.1mm))\n  (condition \"A.intersectsArea('X')\"))\n\
             (rule \"nothing known\"\n  (constraint length (max 10mm))\n  (condition \"A.intersectsArea('X')\"))",
        );
        assert_eq!(rules.area_rules.len(), 1);
        assert_eq!(rules.area_rules[0].name, "mixed");
        assert_eq!(
            rules.area_rules[0].limits,
            [("min_clearance", 0.1), ("min_trace_width", 0.1)]
        );
        let said: Vec<(&str, &str)> = rules
            .unmapped
            .iter()
            .map(|(name, why)| (name.as_str(), why.as_str()))
            .collect();
        assert_eq!(said.len(), 4, "{said:?}");
        assert_eq!(said[0].0, "mixed");
        assert!(said[0].1.contains("the `opt` of `track_width`"), "{said:?}");
        assert!(said[0].1.contains("`diff_pair_gap`"), "{said:?}");
        assert!(
            said[0].1.contains("the rest of the rule was imported"),
            "{said:?}"
        );
        assert_eq!(said[1].0, "and more");
        assert!(
            said[1]
                .1
                .contains("`A.Type == 'Via' && A.enclosedByArea('X')`"),
            "{said:?}"
        );
        assert_eq!(said[2].0, "outer only");
        assert!(said[2].1.contains("(layer outer)"), "{said:?}");
        assert_eq!(said[3].0, "nothing known");
        assert!(said[3].1.contains("`length`"), "{said:?}");
        assert!(said[3].1.contains("was not imported"), "{said:?}");
    }
}
