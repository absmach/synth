// SPDX-License-Identifier: Apache-2.0

//! Board-scoped datasheet review records and the fabrication readiness gate.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read as _, Seek as _};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::Digest as _;
use synth_diagnostics::{Gate, GateStatus};

pub const EVIDENCE_SCHEMA: &str = "synth.datasheet-evidence.v2";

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

/// Evidence for one component instance bound to its current registry identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartEvidence {
    pub refdes: String,
    #[serde(default)]
    pub part_id: String,
    pub classification: Classification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exemption_reason: Option<String>,
    #[serde(default)]
    pub part_review_sha256: String,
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
    /// Local PDF actually reviewed. The gate re-hashes this file on every run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document_path: Option<String>,
    #[serde(default)]
    pub reviewed_pages: Vec<u32>,
    #[serde(default)]
    pub reviewed_sections: Vec<String>,
    #[serde(default)]
    pub extracted_facts: Vec<String>,
    #[serde(default)]
    pub claim_citations: Vec<ClaimCitation>,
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
pub struct ClaimCitation {
    pub fact: String,
    pub page: u32,
    pub quote: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectionEvidence {
    pub schema_version: String,
    /// SHA-256 to source and pages actually extracted and returned through MCP.
    #[serde(default)]
    pub documents: BTreeMap<String, InspectedDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectedDocument {
    #[serde(default)]
    pub source_urls: BTreeSet<String>,
    #[serde(default)]
    pub pages: BTreeMap<u32, String>,
}

pub const INSPECTION_SCHEMA: &str = "synth.datasheet-inspection.v3";

#[must_use]
pub fn inspection_path(evidence_path: &Path) -> PathBuf {
    let mut path = evidence_path.to_path_buf();
    let name = path.file_name().map_or_else(
        || "board.datasheet-evidence.json".into(),
        |n| n.to_string_lossy(),
    );
    path.set_file_name(name.replace(".datasheet-evidence.json", ".datasheet-inspection.json"));
    path
}

pub fn record_inspection(
    evidence_path: &Path,
    document_sha256: &str,
    source_url: &str,
    pages: &[(u32, String)],
) -> Result<(), String> {
    if !source_url.starts_with("https://") {
        return Err("datasheet source_url must use HTTPS".into());
    }
    let path = inspection_path(evidence_path);
    let mut ledger = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<InspectionEvidence>(&bytes)
            .map_err(|error| format!("invalid inspection ledger '{}': {error}", path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => InspectionEvidence {
            schema_version: INSPECTION_SCHEMA.to_owned(),
            documents: BTreeMap::new(),
        },
        Err(error) => {
            return Err(format!(
                "cannot read inspection ledger '{}': {error}",
                path.display()
            ));
        }
    };
    if ledger.schema_version != INSPECTION_SCHEMA {
        ledger = InspectionEvidence {
            schema_version: INSPECTION_SCHEMA.to_owned(),
            documents: BTreeMap::new(),
        };
    }
    let inspected = ledger
        .documents
        .entry(document_sha256.to_owned())
        .or_insert_with(|| InspectedDocument {
            source_urls: BTreeSet::new(),
            pages: BTreeMap::new(),
        });
    inspected.source_urls.insert(source_url.to_owned());
    for (page, text) in pages {
        if inspected
            .pages
            .get(page)
            .is_some_and(|existing| existing != text)
        {
            return Err(format!("extracted text changed for PDF page {page}"));
        }
        inspected.pages.insert(*page, text.clone());
    }
    let extracted_bytes: usize = inspected.pages.values().map(String::len).sum();
    if extracted_bytes > 8 * 1024 * 1024 {
        return Err("inspection ledger is limited to 8 MiB of extracted text per PDF".into());
    }
    let bytes = serde_json::to_vec_pretty(&ledger)
        .map_err(|error| format!("could not encode inspection ledger: {error}"))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|error| {
        format!(
            "cannot write inspection ledger '{}': {error}",
            tmp.display()
        )
    })?;
    std::fs::rename(&tmp, &path).map_err(|error| {
        format!(
            "cannot install inspection ledger '{}': {error}",
            path.display()
        )
    })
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
fn exemption_allowed_without_mpn(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "resistor"
            | "capacitor"
            | "inductor"
            | "connector"
            | "crystal"
            | "header"
            | "mounting_hole"
            | "fiducial"
            | "test_point"
            | "testpoint"
    )
}

fn normalized_pin_name(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

fn pin_name_base(name: &str) -> String {
    let normalized = normalized_pin_name(name);
    normalized
        .rsplit_once('_')
        .filter(|(_, suffix)| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
        .map_or(normalized.clone(), |(base, _)| base.to_owned())
}

fn pin_name_matches(registry_names: &[String], registry_name: &str, supplied_name: &str) -> bool {
    if normalized_pin_name(registry_name) == normalized_pin_name(supplied_name) {
        return true;
    }
    let base = pin_name_base(registry_name);
    if base != pin_name_base(supplied_name) {
        return false;
    }
    registry_names
        .iter()
        .filter(|name| pin_name_base(name) == base)
        .count()
        == 1
}

/// Stable identity for a component's datasheet review. Placement, routing,
/// layer count, and unrelated component edits are intentionally excluded.
///
/// # Panics
///
/// Panics only if serializing the in-memory component snapshot unexpectedly
/// fails. The snapshot contains JSON-compatible values, so this is not
/// expected for a valid component.
#[must_use]
pub fn component_review_sha256(component: &synth_ir::Component) -> String {
    let snapshot = serde_json::json!({
        "kind": component.kind,
        "value": component.value,
        "properties": component.properties,
        "part": component.part,
    });
    let bytes = serde_json::to_vec(&snapshot).expect("component snapshot serializes");
    sha256_digest_hex(&sha2::Sha256::digest(bytes))
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub fn sha256_digest_hex(digest: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        write!(&mut hex, "{byte:02x}").expect("writing to String cannot fail");
    }
    hex
}

/// Validate and hash a local PDF without reading the full file into memory.
pub fn hash_pdf(path: &Path) -> Result<String, &'static str> {
    let mut file = std::fs::File::open(path).map_err(|_| "document_unavailable")?;
    let metadata = file.metadata().map_err(|_| "document_unavailable")?;
    if metadata.len() > 32 * 1024 * 1024 {
        return Err("document_too_large");
    }
    let mut header = [0_u8; 5];
    file.read_exact(&mut header)
        .map_err(|_| "document_invalid")?;
    if &header != b"%PDF-" {
        return Err("document_not_pdf");
    }
    file.rewind().map_err(|_| "document_unavailable")?;
    let mut hasher = sha2::Sha256::new();
    let mut buffer = vec![0_u8; 64 * 1024].into_boxed_slice();
    loop {
        let count = file.read(&mut buffer).map_err(|_| "document_unavailable")?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(sha256_digest_hex(&hasher.finalize()))
}

fn normalized_text(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn reviewed_document_matches(
    item: &PartEvidence,
    evidence_path: &Path,
) -> Result<PathBuf, &'static str> {
    let Some(path) = item.document_path.as_deref() else {
        return Err("document_missing");
    };
    let Some(expected) = item.document_sha256.as_deref() else {
        return Err("document_hash_missing");
    };
    if !valid_sha256(expected) {
        return Err("document_hash_invalid");
    }
    let document = Path::new(path);
    let resolved = if document.is_absolute() {
        document.to_path_buf()
    } else {
        evidence_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(document)
    };
    let actual = hash_pdf(&resolved)?;
    if !actual.eq_ignore_ascii_case(expected) {
        return Err("document_changed");
    }
    Ok(resolved)
}

fn extract_pdf_page_text(document_path: &Path, page: u32) -> Result<String, &'static str> {
    let args = vec![
        "-layout".to_owned(),
        "-enc".to_owned(),
        "UTF-8".to_owned(),
        "-f".to_owned(),
        page.to_string(),
        "-l".to_owned(),
        page.to_string(),
        document_path.display().to_string(),
        "-".to_owned(),
    ];
    let output = synth_router::process::run(
        Path::new("pdftotext"),
        &args,
        std::time::Duration::from_secs(15),
        256 * 1024,
    )
    .map_err(|_| "document_text_unavailable")?;
    if !output.succeeded() || output.output_truncated || output.stdout.trim().is_empty() {
        return Err("document_text_unavailable");
    }
    Ok(output.stdout)
}

/// Check every board component. Absence of an explicit record is incomplete;
/// registry presence or a datasheet URL alone is not a reviewed classification.
#[must_use]
// One component-by-component pass keeps coverage and findings in sync.
#[allow(clippy::too_many_lines)]
pub fn gate(board: &synth_ir::Board, path: &Path) -> (Gate, Vec<String>) {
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
        if item.part_review_sha256 != component_review_sha256(component) {
            findings.push(format!(
                "{}: stale_evidence (component identity or registry definition changed)",
                component.refdes
            ));
            incomplete = true;
            continue;
        }
        if item.classification == Classification::Exempt {
            let exact_mpn_available = part
                .mpn
                .as_deref()
                .is_some_and(|mpn| !mpn.trim().is_empty());
            let declared_kind_matches = component.kind.eq_ignore_ascii_case(&part.kind);
            if !declared_kind_matches
                || !exemption_allowed_without_mpn(&part.kind)
                || exact_mpn_available
            {
                findings.push(format!(
                    "{}: required_component_cannot_be_exempted ({} requires datasheet review{})",
                    component.refdes,
                    part.kind,
                    if exact_mpn_available {
                        " and exact MPN is available"
                    } else {
                        ""
                    }
                ));
                failed = true;
            } else if item
                .exemption_reason
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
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
        let document_path = match reviewed_document_matches(item, path) {
            Ok(document_path) => document_path,
            Err(reason) => {
                findings.push(format!(
                    "{}: {reason} (attach the retrieved datasheet PDF and record its tool-computed hash)",
                    component.refdes
                ));
                incomplete = true;
                continue;
            }
        };
        let inspection_path = inspection_path(path);
        let inspected_document = std::fs::read(&inspection_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<InspectionEvidence>(&bytes).ok())
            .filter(|ledger| ledger.schema_version == INSPECTION_SCHEMA)
            .and_then(|ledger| {
                ledger
                    .documents
                    .get(item.document_sha256.as_deref()?)
                    .cloned()
            })
            .filter(|document| {
                document
                    .source_urls
                    .contains(item.source_url.as_deref().unwrap_or_default())
            });
        let inspected_pages = inspected_document.as_ref().map(|document| &document.pages);
        if item.reviewed_pages.is_empty()
            || item
                .reviewed_pages
                .iter()
                .any(|page| !inspected_pages.is_some_and(|pages| pages.contains_key(page)))
        {
            findings.push(format!(
                "{}: pages_not_inspected (call synth_inspect_datasheet and cite returned pages)",
                component.refdes
            ));
            incomplete = true;
            continue;
        }
        let mut verified_source_pages = BTreeMap::new();
        for fact in &item.extracted_facts {
            let citations = item
                .claim_citations
                .iter()
                .filter(|citation| citation.fact == *fact)
                .collect::<Vec<_>>();
            if citations.is_empty() {
                findings.push(format!(
                    "{}: uncited_fact (add a page citation and exact supporting quote for each extracted fact)",
                    component.refdes
                ));
                incomplete = true;
                continue;
            }
            for citation in citations {
                if !item.reviewed_pages.contains(&citation.page) {
                    findings.push(format!(
                        "{}: citation_page_not_reviewed (page {} is not listed in reviewed_pages)",
                        component.refdes, citation.page
                    ));
                    failed = true;
                    continue;
                }
                if inspected_pages
                    .and_then(|pages| pages.get(&citation.page))
                    .is_none()
                {
                    findings.push(format!(
                        "{}: citation_page_not_inspected (page {} was not extracted for this PDF)",
                        component.refdes, citation.page
                    ));
                    failed = true;
                    continue;
                }
                if !verified_source_pages.contains_key(&citation.page) {
                    verified_source_pages.insert(
                        citation.page,
                        extract_pdf_page_text(&document_path, citation.page),
                    );
                }
                let source_text = match verified_source_pages.get(&citation.page) {
                    Some(Ok(source_text)) => source_text,
                    Some(Err(reason)) => {
                        findings.push(format!(
                            "{}: {reason} (could not re-extract cited page {} from the hashed PDF)",
                            component.refdes, citation.page
                        ));
                        incomplete = true;
                        continue;
                    }
                    None => unreachable!("verified source page was inserted"),
                };
                let quote = normalized_text(&citation.quote);
                if quote.chars().count() < 20 || !normalized_text(source_text).contains(&quote) {
                    findings.push(format!(
                        "{}: citation_not_in_source (quote for page {} does not match extracted PDF text)",
                        component.refdes, citation.page
                    ));
                    failed = true;
                }
            }
        }
        let expected_pin_numbers: BTreeSet<String> =
            part.pins.iter().map(|pin| pin.number.0.clone()).collect();
        let reviewed_pin_numbers: BTreeSet<String> =
            item.reviewed_pin_map.values().cloned().collect();
        if reviewed_pin_numbers != expected_pin_numbers
            || item.reviewed_pin_map.len() != reviewed_pin_numbers.len()
        {
            let supplied_numbers: Vec<_> = item.reviewed_pin_map.values().collect();
            let has_conflict = supplied_numbers.len() != reviewed_pin_numbers.len()
                || reviewed_pin_numbers
                    .iter()
                    .any(|number| !expected_pin_numbers.contains(number));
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
        let registry_pin_names: Vec<_> = part.pins.iter().map(|pin| pin.name.clone()).collect();
        if let Some((datasheet_name, number)) =
            item.reviewed_pin_map.iter().find(|(name, number)| {
                !part.pins.iter().any(|pin| {
                    pin.number.0 == **number
                        && pin_name_matches(&registry_pin_names, &pin.name, name)
                })
            })
        {
            let registry_names = part
                .pins
                .iter()
                .filter(|pin| pin.number.0 == *number)
                .map(|pin| pin.name.as_str())
                .collect::<Vec<_>>();
            findings.push(format!(
                "{}: pin_map_name_mismatch (datasheet label '{}' at package pin {} does not match registry label(s) {:?})",
                component.refdes, datasheet_name, number, registry_names
            ));
            failed = true;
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
            && item.reviewed_sections.iter().any(|s| !s.trim().is_empty())
            && item.extracted_facts.iter().any(|s| !s.trim().is_empty())
            && item.design_decisions.iter().any(|s| !s.trim().is_empty())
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

#[cfg(test)]
mod tests {
    use super::{
        INSPECTION_SCHEMA, InspectionEvidence, exemption_allowed_without_mpn, inspection_path,
        pin_name_matches, record_inspection,
    };

    #[test]
    fn only_explicit_generic_kinds_are_exemptible_without_an_mpn() {
        for kind in [
            "resistor",
            "capacitor",
            "inductor",
            "connector",
            "crystal",
            "testpoint",
        ] {
            assert!(exemption_allowed_without_mpn(kind), "{kind}");
        }
        for kind in [
            "opamp",
            "memory",
            "fpga",
            "modem",
            "secure_element",
            "display",
            "level_shifter",
            "filter",
            "sensor",
        ] {
            assert!(!exemption_allowed_without_mpn(kind), "{kind}");
        }
    }

    #[test]
    fn numeric_pin_suffixes_are_only_ignored_when_unambiguous() {
        let pins = vec!["GND_1".to_owned(), "GND_7".to_owned()];
        assert!(!pin_name_matches(&pins, "GND_1", "GND_7"));
        assert!(!pin_name_matches(&pins, "GND_7", "GND_1"));
        assert!(pin_name_matches(&pins, "GND_1", "GND_1"));

        let unique = vec!["GND_1".to_owned()];
        assert!(pin_name_matches(&unique, "GND_1", "GND"));
    }

    #[test]
    fn inspection_pages_and_source_urls_survive_design_revision_changes() {
        let dir = tempfile::tempdir().unwrap();
        let evidence_path = dir.path().join("board.synth.datasheet-evidence.json");
        let first = (1..=13)
            .map(|page| (page, format!("datasheet page {page}")))
            .collect::<Vec<_>>();
        let second = (14..=26)
            .map(|page| (page, format!("datasheet page {page}")))
            .collect::<Vec<_>>();
        let digest = "a".repeat(64);
        record_inspection(
            &evidence_path,
            &digest,
            "https://manufacturer.example/first.pdf",
            &first,
        )
        .unwrap();
        record_inspection(
            &evidence_path,
            &digest,
            "https://manufacturer.example/updated.pdf",
            &second,
        )
        .unwrap();
        let bytes = std::fs::read(inspection_path(&evidence_path)).unwrap();
        let ledger: InspectionEvidence = serde_json::from_slice(&bytes).unwrap();
        let document = &ledger.documents[&digest];
        assert_eq!(ledger.schema_version, INSPECTION_SCHEMA);
        assert_eq!(document.pages.len(), 26);
        assert_eq!(document.source_urls.len(), 2);
    }
}
