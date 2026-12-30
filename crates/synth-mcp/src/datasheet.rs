// SPDX-License-Identifier: Apache-2.0

//! Board-scoped datasheet review records and the fabrication readiness gate.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use synth_diagnostics::{Gate, GateStatus};

pub const EVIDENCE_SCHEMA: &str = "synth.datasheet-evidence.v1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Classification {
    Required,
    Exempt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    #[default]
    NotApplicable,
    Retrieved,
    Reviewed,
    Unavailable,
}

/// Evidence for one component instance in one compiled design revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartEvidence {
    pub refdes: String,
    #[serde(default)]
    pub part_id: String,
    pub classification: Classification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_reason: Option<String>,
    #[serde(default)]
    pub design_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    #[serde(default)]
    pub status: ReviewStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_sha256: Option<String>,
    #[serde(default)]
    pub reviewed_sections: Vec<String>,
    #[serde(default)]
    pub extracted_facts: Vec<String>,
    #[serde(default)]
    pub design_decisions: Vec<String>,
    /// Datasheet pin name to physical pin number, checked against the
    /// resolved registry part.
    #[serde(default)]
    pub reviewed_pin_map: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatasheetEvidence {
    pub schema_version: String,
    #[serde(default)]
    pub parts: Vec<PartEvidence>,
}

impl Default for DatasheetEvidence {
    fn default() -> Self {
        Self {
            schema_version: EVIDENCE_SCHEMA.to_owned(),
            parts: Vec::new(),
        }
    }
}

/// Canonical sidecar path. It remains outside the design hash: the records
/// themselves carry the hash they reviewed, avoiding a recursive identity.
#[must_use]
pub fn evidence_path(file_name: &str) -> PathBuf {
    let mut path = PathBuf::from(file_name);
    let name = path.file_name().map_or_else(
        || "board.synth".into(),
        |name| name.to_string_lossy().into_owned(),
    );
    path.set_file_name(format!("{name}.datasheet-evidence.json"));
    path
}

fn expected_package(part: &synth_registry::Part) -> Option<String> {
    part.provenance
        .as_ref()
        .and_then(|p| p.package.clone())
        .or_else(|| part.kicad_footprint.clone())
}

/// Component classes whose datasheet constraints are material to a board
/// handoff. These cannot be silenced with an exemption record.
fn inherently_required(kind: &str) -> bool {
    let kind = kind.to_ascii_lowercase();
    [
        "ic",
        "mcu",
        "processor",
        "module",
        "regulator",
        "power",
        "protection",
        "tvs",
        "esd",
        "clock",
        "crystal",
        "oscillator",
        "battery",
        "charger",
        "connector",
        "transistor",
        "mosfet",
        "fuse",
    ]
    .iter()
    .any(|needle| kind.contains(needle))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Check every board component. Absence of an explicit record is incomplete;
/// registry presence or a datasheet URL alone is not a reviewed classification.
#[must_use]
pub fn gate(board: &synth_ir::Board, path: &Path, design_sha256: &str) -> (Gate, Vec<String>) {
    if board.components.is_empty() {
        return (
            Gate::empty("datasheet_evidence", "board has no components"),
            Vec::new(),
        );
    }
    let evidence = match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<DatasheetEvidence>(&bytes) {
            Ok(evidence) if evidence.schema_version == EVIDENCE_SCHEMA => evidence,
            Ok(_) => {
                return (
                    Gate::blocked(
                        "datasheet_evidence",
                        "unsupported datasheet evidence schema",
                    )
                    .with_evidence(path.display().to_string()),
                    vec![format!(
                        "invalid_schema: evidence schema must be {EVIDENCE_SCHEMA}"
                    )],
                );
            }
            Err(error) => {
                return (
                    Gate::blocked(
                        "datasheet_evidence",
                        format!("evidence is not readable: {error}"),
                    )
                    .with_evidence(path.display().to_string()),
                    vec![format!("invalid_evidence: {error}")],
                );
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let findings = board
                .components
                .iter()
                .map(|c| {
                    format!(
                        "missing_classification: {} has no evidence record",
                        c.refdes
                    )
                })
                .collect::<Vec<_>>();
            return (
                Gate::blocked(
                    "datasheet_evidence",
                    format!(
                        "{} component(s) lack explicit datasheet classification",
                        findings.len()
                    ),
                )
                .with_evidence(path.display().to_string())
                .with_coverage(0, board.components.len()),
                findings,
            );
        }
        Err(error) => {
            return (
                Gate::blocked(
                    "datasheet_evidence",
                    format!("cannot read evidence: {error}"),
                )
                .with_evidence(path.display().to_string()),
                vec![format!("unavailable: {error}")],
            );
        }
    };

    let mut findings = Vec::new();
    let mut checked = 0;
    let mut incomplete = false;
    let mut failed = false;
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            findings.push(format!(
                "unresolved_part: {} has no resolved registry part",
                component.refdes
            ));
            failed = true;
            continue;
        };
        let matches: Vec<_> = evidence
            .parts
            .iter()
            .filter(|e| e.refdes == component.refdes)
            .collect();
        if matches.len() != 1 {
            findings.push(format!(
                "{}: expected one classification record, found {}",
                component.refdes,
                matches.len()
            ));
            if matches.is_empty() {
                incomplete = true;
            } else {
                failed = true;
            }
            continue;
        }
        let item = matches[0];
        checked += 1;
        if item.part_id != part.id.as_str() {
            findings.push(format!(
                "{}: part_id_mismatch (record {}, current {})",
                component.refdes, item.part_id, part.id
            ));
            failed = true;
            continue;
        }
        if item.design_sha256 != design_sha256 {
            findings.push(format!(
                "{}: stale_evidence (design revision changed)",
                component.refdes
            ));
            incomplete = true;
            continue;
        }
        if item.classification == Classification::Exempt {
            if inherently_required(&component.kind) {
                findings.push(format!(
                    "{}: required_component_cannot_be_exempted ({} requires datasheet review)",
                    component.refdes, component.kind
                ));
                failed = true;
            } else if item.exemption_reason.as_deref().is_none_or(str::is_empty) {
                findings.push(format!("{}: exemption_requires_reason", component.refdes));
                failed = true;
            }
            continue;
        }
        let expected_mpn = part.mpn.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let expected_package = expected_package(part)
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        if expected_mpn.is_none() || expected_package.is_none() {
            findings.push(format!("{}: identity_incomplete (current registry part needs an exact MPN and package before datasheet review)", component.refdes));
            failed = true;
            continue;
        }
        if item.mpn.as_deref().map(str::trim) != expected_mpn
            || item.package.as_deref().map(str::trim) != expected_package.as_deref()
        {
            findings.push(format!(
                "{}: mpn_package_mismatch (recorded identity does not match current registry part)",
                component.refdes
            ));
            failed = true;
            continue;
        }
        if item.status == ReviewStatus::Unavailable {
            findings.push(format!(
                "{}: source_unavailable (provide an accessible manufacturer or supplier source)",
                component.refdes
            ));
            incomplete = true;
            continue;
        }
        if item.status == ReviewStatus::NotApplicable {
            findings.push(format!(
                "{}: review_status_missing (required parts must be retrieved or reviewed)",
                component.refdes
            ));
            incomplete = true;
            continue;
        }
        if item.status == ReviewStatus::Retrieved {
            findings.push(format!("{}: retrieval_not_review (review sections/pages and record checked facts and design decisions)", component.refdes));
            incomplete = true;
            continue;
        }
        let expected_pin_map: BTreeMap<String, String> = part
            .pins
            .iter()
            .map(|pin| (pin.name.clone(), pin.number.0.clone()))
            .collect();
        if item.reviewed_pin_map != expected_pin_map {
            let has_conflict = item.reviewed_pin_map.iter().any(|(name, number)| {
                expected_pin_map
                    .get(name)
                    .is_some_and(|expected| expected != number)
            });
            if has_conflict {
                findings.push(format!(
                    "{}: pin_map_conflict (reviewed pin numbers differ from current registry definition)",
                    component.refdes
                ));
                failed = true;
            } else {
                findings.push(format!(
                    "{}: pin_map_incomplete (record the exact datasheet pin-name to package-pin mapping)",
                    component.refdes
                ));
                incomplete = true;
            }
            continue;
        }
        let complete = item
            .source_url
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && item
                .document_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            && (item
                .document_revision
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || item.document_sha256.as_deref().is_some_and(valid_sha256))
            && item.document_sha256.as_deref().is_none_or(valid_sha256)
            && !item.reviewed_sections.is_empty()
            && !item.extracted_facts.is_empty()
            && !item.design_decisions.is_empty()
            && item
                .reviewer
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());
        if !complete {
            findings.push(format!("{}: incomplete_review (source identity, reviewed sections, facts, decisions, and reviewer are required)", component.refdes));
            incomplete = true;
        }
    }
    let status = if incomplete {
        GateStatus::Blocked
    } else if failed {
        GateStatus::Fail
    } else {
        GateStatus::Pass
    };
    let gate = if status == GateStatus::Pass {
        Gate::pass("datasheet_evidence")
    } else if status == GateStatus::Blocked {
        Gate::blocked(
            "datasheet_evidence",
            format!("{} datasheet evidence finding(s)", findings.len()),
        )
    } else {
        Gate::fail(
            "datasheet_evidence",
            format!("{} datasheet evidence finding(s)", findings.len()),
        )
    }
    .with_evidence(path.display().to_string())
    .with_coverage(checked, board.components.len());
    (gate, findings)
}
