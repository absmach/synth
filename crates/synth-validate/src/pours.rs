//! Declared copper fills (`pour "NET" { around REF, … }`).
//!
//! A pour gives a high-current path copper the router cannot neck down. It
//! is drawn round the named parts' pads on its net, so each name has to
//! resolve before the exporter can place it. One code:
//!
//! - `E-SYNTH-POUR-001` (error): the pour names a net the design does not
//!   declare, a part that is missing or has no pin on that net, a layer the
//!   board does not have as copper, or a negative margin. Any of these would
//!   otherwise export a fill in the wrong place, or none at all.

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity};
use synth_ir::{Board, Pour};

use crate::{ErcCategory, ErcRule};

const CODE: &str = "E-SYNTH-POUR-001";

/// `E-SYNTH-POUR-001` in the ERC registry.
#[derive(Debug)]
pub struct PourRule;

impl ErcRule for PourRule {
    fn code(&self) -> &'static str {
        CODE
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for pour in &board.pours {
            check_pour(board, pour, file, &mut out);
        }
        out
    }
}

/// The copper layer names a board with `count` layers has, outermost first.
fn copper_layer_names(count: u32) -> Vec<String> {
    let mut names = vec!["F.Cu".to_string()];
    for inner in 1..count.saturating_sub(1) {
        names.push(format!("In{inner}.Cu"));
    }
    names.push("B.Cu".to_string());
    names
}

fn check_pour(board: &Board, pour: &Pour, file: &str, out: &mut Vec<Diagnostic>) {
    let mut report = |title: &str, found: String, expected: &str| {
        out.push(
            DiagnosticBuilder::new(CODE, Severity::Error, title)
                .location(Location::from_span(file.to_string(), pour.source_span))
                .expected(expected.to_string())
                .found(found)
                .explanation_url(format!("synth.docs/diagnostics/{CODE}"))
                .build(),
        );
    };
    let Some(net) = board.nets.iter().find(|net| net.name == pour.net) else {
        report(
            "pour names a net the design does not declare",
            format!("no net named `{}`", pour.net),
            "an existing net",
        );
        return;
    };
    for refdes in &pour.around {
        let Some(component) = board.components.iter().find(|c| &c.refdes == refdes) else {
            report(
                "pour names a part the design does not declare",
                format!("no component `{refdes}` to pour `{}` around", pour.net),
                "a part with a pin on the poured net",
            );
            continue;
        };
        if !net.endpoints.iter().any(|e| e.component == component.id) {
            report(
                "pour names a part with no pin on its net",
                format!("`{refdes}` has no pin on `{}`", pour.net),
                "a part with a pin on the poured net",
            );
        }
    }
    let copper = copper_layer_names(board.layers);
    for layer in &pour.layers {
        if !copper.iter().any(|name| name == layer) {
            report(
                "pour names a layer that is not copper on this board",
                format!("`{layer}` on a {}-layer board", board.layers),
                &format!("one of {}", copper.join(", ")),
            );
        }
    }
    if pour.margin.is_some_and(|margin| margin.to_mm() < 0.0) {
        report(
            "pour margin is negative",
            format!(
                "margin {} mm",
                pour.margin.map_or(0.0, synth_ir::Length::to_mm)
            ),
            "a margin of zero or more",
        );
    }
}
