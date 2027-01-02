// SPDX-License-Identifier: Apache-2.0

//! Electrical-rule checking.
//!
//! Consumes the canonical [`synth_ir::Board`] (post-lowering) and
//! runs every registered [`ErcRule`]. Each rule emits zero or more
//! [`Diagnostic`]s; the engine concatenates them in
//! rule-registration order.
//!
//! Rule contract — all three are mandatory:
//!
//! - **Deterministic.** Identical input IR produces identical
//!   diagnostics in identical order.
//! - **Local.** Rules reason about the IR; they do not read files,
//!   the network, or process state.
//! - **Single-purpose.** One diagnostic code per rule. Composite
//!   rules split into one struct per code.

#![forbid(unsafe_code)]

use synth_diagnostics::{Diagnostic, DiagnosticBuilder, EntityRef, Location, PatchKind, Severity};
use synth_ir::{Board, Component, ComponentId, NetId, PinId};
use synth_registry::{ElectricalType, PinCapability};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErcCategory {
    Connectivity,
    Protocol,
    Power,
    RequiredSupport,
    Naming,
    Geometry,
    Clock,
    Reset,
    Boot,
    Rf,
    Analog,
    Board,
}

pub trait ErcRule {
    fn code(&self) -> &'static str;
    fn category(&self) -> ErcCategory;
    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic>;
}

/// Run every registered rule against `board` and return the
/// concatenated diagnostics. Ordering is part of the agent-facing
/// contract.
pub mod anomaly;
pub mod areas;
pub mod config;
pub mod deep_erc;
pub mod divider_tolerance;
pub mod ground_domains;
mod module_deviations;
pub mod pours;
pub use anomaly::{BoardFeatureVec, GraphAnomalyDetectorRule, extract_features};
pub use config::{ErcConfig, PinConflictTable};

pub mod value;
pub use value::{parse_capacitance, parse_inductance, parse_resistance, parse_voltage};

mod impedance;
pub mod patch_mlp;
mod stackup;
mod thermal;
pub use patch_mlp::PatchMlp;

pub mod board_estimate;
pub use board_estimate::{
    BoardEstimate, board_size_diagnostics, estimate_board_size, hard_hint_diagnostics,
};

pub mod placement;
pub mod preflight;
pub mod requirements;
pub use placement::{validate_placement, validate_placement_keepouts};
pub use preflight::{
    PreflightOptions, placement_preflight, placement_preflight_unsaved, preflight_hint,
};

pub fn run_erc(board: &Board, file: &str) -> Vec<Diagnostic> {
    run_erc_with_config(board, file, &ErcConfig::default())
}

/// Codes a waiver may never accept. Human sign-off is not the author's to
/// waive, and an unreviewed part stays visible until a person reviews it.
pub const UNWAIVABLE_CODES: &[&str] = &["W-SYNTH-PART-UNVERIFIED"];

/// The blocking findings an `override` may accept: those of KiCad's board
/// check that are a judgement about how parts sit, which the designer of a
/// board is entitled to make. A short, an open connection or copper closer
/// than the fabricator can make is not on the list and never will be: that
/// is a board that does not match its schematic or cannot be built. What a
/// part's own footprint does to its own pads is listed apart, in
/// [`PAD_GAP_CODE`], [`OWN_COPPER_CODES`] and [`MASK_WINDOW_CODE`].
pub const OVERRIDABLE_CODES: &[&str] = &[
    "courtyards_overlap",
    "pth_inside_courtyard",
    "npth_inside_courtyard",
];

/// The one clearance an `override` may accept: the gap between two pads of
/// one part. That gap is the part's own and no routing changes it. Where it
/// is no smaller than the manufacturer makes, the board can be built, and
/// what it falls short of is a rule of the design's own, such as a wider gap
/// asked of a power net. Whether that rule gives way at this part is its
/// owner's call. Copper closer than the manufacturer makes, and a gap to a
/// track, a zone or another part, is never accepted: see [`pad_gap`].
pub const PAD_GAP_CODE: &str = "clearance";

/// The findings an `override` may accept against a limit the design states
/// for itself, each with the limit it is about: copper of the board that is
/// under one of its own `limits`.
///
/// This is not copper finer than a manufacturer makes, which nobody may
/// accept. A board that names no manufacturer is held to the limits it
/// states, and a board imported with copper under a limit of its own project
/// was built that way. Its owner may change the limit, or keep it for what is
/// drawn from here on and accept the copper that is there, down to a size
/// they name: see [`limit_override`].
pub const LIMIT_FINDINGS: &[(&str, &str)] = &[
    ("track_width", "min_trace_width"),
    ("via_diameter", "min_via_diameter"),
    ("drill_out_of_range", "min_drill"),
    ("annular_width", "min_annular_ring"),
    ("annular_width", "min_pth_annular_ring"),
];

/// A length written as an override's target writes it: `0.2mm` or `8mil`.
fn target_length_nm(text: &str) -> Option<i64> {
    let (number, per_unit) = match text.strip_suffix("mm") {
        Some(number) => (number, 1_000_000.0),
        None => (text.strip_suffix("mil")?, 25_400.0),
    };
    let value: f64 = number.parse().ok()?;
    #[allow(clippy::cast_possible_truncation)]
    let nm = (value * per_unit).round() as i64;
    (value.is_finite() && nm > 0).then_some(nm)
}

/// Why an override of a [`LIMIT_FINDINGS`] code is not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitOverrideRefusal {
    /// The target is not `"<limit> <size>"` with the limit of this finding.
    Malformed { limit: &'static str },
    /// The board names a manufacturer: its limits are not the design's own.
    ManufacturerNamed,
    /// The board's `limits` block does not state this limit.
    NotStated { limit: &'static str },
    /// The size is not below the stated limit, so nothing is accepted by it.
    NotBelow { limit: &'static str, stated_nm: i64 },
}

/// The limit and the size an override of `code` accepts copper down to,
/// written `"min_drill 0.2mm"`: the limit that finding is about, and a size
/// below what the board's own `limits` block states for it. `None` for a
/// code that is not one of [`LIMIT_FINDINGS`].
///
/// Accepted only on a board that names no manufacturer and states the limit
/// itself. One statement accepts the copper of one limit down to one size;
/// anything smaller still blocks, and no statement switches a check off.
pub fn limit_override(
    board: &Board,
    code: &str,
    target: &str,
) -> Option<Result<(&'static str, i64), LimitOverrideRefusal>> {
    let parts = override_parts(target);
    let fallback_limit = LIMIT_FINDINGS
        .iter()
        .find(|(finding, _)| *finding == code)
        .map(|(_, limit)| *limit)?;
    let limit = parts
        .first()
        .copied()
        .and_then(|named| {
            LIMIT_FINDINGS
                .iter()
                .find(|(finding, limit)| *finding == code && *limit == named)
                .map(|(_, limit)| *limit)
        })
        .unwrap_or(fallback_limit);
    let size = match parts.as_slice() {
        [named, size] if *named == limit => target_length_nm(size),
        _ => None,
    };
    let Some(size_nm) = size else {
        return Some(Err(LimitOverrideRefusal::Malformed { limit }));
    };
    if board.manufacturer.is_some() {
        return Some(Err(LimitOverrideRefusal::ManufacturerNamed));
    }
    let stated = board
        .limits
        .entries()
        .iter()
        .find(|(name, _)| *name == limit)
        .and_then(|(_, stated)| *stated);
    let Some(stated) = stated else {
        return Some(Err(LimitOverrideRefusal::NotStated { limit }));
    };
    if size_nm >= stated.0 {
        return Some(Err(LimitOverrideRefusal::NotBelow {
            limit,
            stated_nm: stated.0,
        }));
    }
    Some(Ok((limit, size_nm)))
}

/// The part and its two pads an override of [`PAD_GAP_CODE`] names, written
/// `"J15.A4 J15.B8"`: two different pads of the same part.
#[must_use]
pub fn pad_gap(target: &str) -> Option<(&str, [&str; 2])> {
    let parts = override_parts(target);
    let [first, second] = parts.as_slice() else {
        return None;
    };
    let (part, a) = first.split_once('.')?;
    let (other, b) = second.split_once('.')?;
    (part == other && !part.is_empty() && !a.is_empty() && !b.is_empty() && a != b)
        .then_some((part, [a, b]))
}

/// The findings an `override` may accept between a part's own drawn copper
/// and one of its own pads: the two touch, or the copper joins two pads of
/// different nets. A solder jumper drawn closed is made that way. Both items
/// are the part's own, laid by whoever drew the footprint; copper of a track,
/// a zone or another part is never accepted.
pub const OWN_COPPER_CODES: &[&str] = &["clearance", "shorting_items"];

/// The part and the pad an override of [`OWN_COPPER_CODES`] names, written
/// `"RP1.1 RP1"`: a pad, and the part it belongs to for its drawn copper.
#[must_use]
pub fn own_copper(target: &str) -> Option<(&str, &str)> {
    let parts = override_parts(target);
    let [first, second] = parts.as_slice() else {
        return None;
    };
    let pad_of = |pad: &'_ str, part: &str| -> bool {
        pad.split_once('.')
            .is_some_and(|(owner, name)| owner == part && !name.is_empty())
    };
    let (pad, part) = if pad_of(first, second) {
        (*first, *second)
    } else if pad_of(second, first) {
        (*second, *first)
    } else {
        return None;
    };
    let (_, name) = pad.split_once('.')?;
    (!part.is_empty()).then_some((part, name))
}

/// The finding an `override` may accept under a window a part draws in the
/// solder mask: a track of the net of one of the part's own pads lies bare
/// in it. A track has to cross the window to reach a pad the window covers.
pub const MASK_WINDOW_CODE: &str = "solder_mask_bridge";

/// The part and the net an override of [`MASK_WINDOW_CODE`] names, written
/// `"RP1 +1V1"`: the part first, then the net of one of its pads.
#[must_use]
pub fn mask_window(target: &str) -> Option<(&str, &str)> {
    let parts = override_parts(target);
    let [part, net] = parts.as_slice() else {
        return None;
    };
    Some((*part, *net))
}

/// Whether `code` on `target` is a finding an override may accept at all.
#[must_use]
pub fn overridable(code: &str, target: &str) -> bool {
    OVERRIDABLE_CODES.contains(&code)
        || (code == PAD_GAP_CODE && pad_gap(target).is_some())
        || (OWN_COPPER_CODES.contains(&code) && own_copper(target).is_some())
        || (code == MASK_WINDOW_CODE && mask_window(target).is_some())
}

/// The parts an override is between: its target, split at spaces and commas.
#[must_use]
pub fn override_parts(target: &str) -> Vec<&str> {
    target
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .collect()
}

/// The override that accepts a board-check finding of `code` between
/// `parts`: the same code, and the same parts in any order. One override
/// accepts one finding; it never switches a check off.
#[must_use]
pub fn override_for<'a>(
    board: &'a Board,
    code: &str,
    parts: &[&str],
) -> Option<&'a synth_ir::Waiver> {
    board.waivers.iter().find(|waiver| {
        let named = override_parts(&waiver.target);
        waiver.overrides
            && waiver.code == code
            && overridable(code, &waiver.target)
            && !waiver.reason.trim().is_empty()
            && named.len() == parts.len()
            && named.iter().all(|part| parts.contains(part))
            && parts.iter().all(|part| named.contains(part))
    })
}

/// The error for an override of [`MASK_WINDOW_CODE`] whose net is on no pad
/// of the part it names: copper of another net bare in the window is a fault
/// of the board, not the part's own.
fn window_net_not_the_parts(
    board: &Board,
    waiver: &synth_ir::Waiver,
    location: &Location,
) -> Option<Diagnostic> {
    if waiver.code != MASK_WINDOW_CODE {
        return None;
    }
    let (part, net) = mask_window(&waiver.target)?;
    let owner = board.components.iter().find(|c| c.refdes == part)?;
    let joined = board
        .nets
        .iter()
        .any(|n| n.name == net && n.endpoints.iter().any(|e| e.component == owner.id));
    (!joined).then(|| {
        DiagnosticBuilder::new(
            "E-SYNTH-OVERRIDE-001",
            Severity::Error,
            "override names a finding that cannot be overridden",
        )
        .location(location.clone())
        .expected(format!("a net one of the pads of {part} is on"))
        .found(format!(
            "{net} is on no pad of {part}; copper of another net bare in the window cannot be overridden; fix the board"
        ))
        .explanation_url("synth.docs/diagnostics/E-SYNTH-OVERRIDE-001")
        .build()
    })
}

/// What an override of copper under the board's own limit is reported as:
/// the note that it stands, or why it is refused.
fn limit_override_note(
    waiver: &synth_ir::Waiver,
    limit: Result<(&'static str, i64), LimitOverrideRefusal>,
    location: Location,
) -> Diagnostic {
    match limit {
        Ok((limit, size_nm)) => DiagnosticBuilder::new(
            "I-SYNTH-OVERRIDE-003",
            Severity::Info,
            "the author overrides a board finding",
        )
        .location(location)
        .found(format!(
            "{} of the board's own copper under its `{limit}`, down to {:.3} mm: {}",
            waiver.code,
            synth_ir::Length(size_nm).to_mm(),
            waiver.reason
        ))
        .explanation_url("synth.docs/diagnostics/I-SYNTH-OVERRIDE-003")
        .build(),
        Err(refusal) => {
            let (expected, found) = match refusal {
                    LimitOverrideRefusal::Malformed { limit } => (
                        format!(
                            "the limit and the size the copper is accepted down to, as \"{limit} 0.2mm\""
                        ),
                        format!("\"{}\"", waiver.target),
                    ),
                    LimitOverrideRefusal::ManufacturerNamed => (
                        "a board that names no manufacturer and states the limit in its own `limits` block".to_string(),
                        format!(
                            "the board names a manufacturer; {} under a manufacturer's limit cannot be overridden; fix the board",
                            waiver.code
                        ),
                    ),
                    LimitOverrideRefusal::NotStated { limit } => (
                        format!("`{limit}` stated in the board's own `limits` block"),
                        format!(
                            "the board does not state `{limit}`; {} under the default profile's limit cannot be overridden; fix the board",
                            waiver.code
                        ),
                    ),
                    LimitOverrideRefusal::NotBelow { limit, stated_nm } => (
                        format!(
                            "a size below the stated `{limit}` of {:.3} mm",
                            synth_ir::Length(stated_nm).to_mm()
                        ),
                        format!("\"{}\", which accepts nothing the limit does not", waiver.target),
                    ),
                };
            DiagnosticBuilder::new(
                "E-SYNTH-OVERRIDE-001",
                Severity::Error,
                "override names a finding that cannot be overridden",
            )
            .location(location)
            .expected(expected)
            .found(found)
            .explanation_url("synth.docs/diagnostics/E-SYNTH-OVERRIDE-001")
            .build()
        }
    }
}

/// Check one `override` and report it. The finding it accepts is raised by
/// the board check, not here, so there is nothing to mark: what can be
/// checked is that the code is one an author may override and that the parts
/// are on the board. A sound override is reported as a note, so a design
/// with overrides never reads as a plain pass.
fn check_override(board: &Board, file: &str, waiver: &synth_ir::Waiver, out: &mut Vec<Diagnostic>) {
    let location = Location::from_span(file.to_string(), waiver.source_span);
    if let Some(limit) = limit_override(board, &waiver.code, &waiver.target) {
        out.push(limit_override_note(waiver, limit, location));
        return;
    }
    if !overridable(&waiver.code, &waiver.target) {
        let own = waiver.code == PAD_GAP_CODE
            || OWN_COPPER_CODES.contains(&waiver.code.as_str())
            || waiver.code == MASK_WINDOW_CODE;
        let expected = if own {
            "two pads of one part, as \"J15.A4 J15.B8\"; a pad and its part for the part's own drawn copper, as \"RP1.1 RP1\"; or a part and the net of one of its pads for its window in the solder mask, as \"RP1 +1V1\"".to_string()
        } else {
            format!("one of: {}", OVERRIDABLE_CODES.join(", "))
        };
        out.push(
            DiagnosticBuilder::new(
                "E-SYNTH-OVERRIDE-001",
                Severity::Error,
                "override names a finding that cannot be overridden",
            )
            .location(location)
            .expected(expected)
            .found(format!(
                "{} between {} cannot be overridden; fix the board",
                waiver.code, waiver.target
            ))
            .explanation_url("synth.docs/diagnostics/E-SYNTH-OVERRIDE-001")
            .build(),
        );
        return;
    }
    let parts = override_parts(&waiver.target);
    // A finding about one part's own pads, copper or window is checked by
    // that part; whether it has those pads is for the board check, which
    // names them in the finding it raises.
    let own = if waiver.code == MASK_WINDOW_CODE {
        mask_window(&waiver.target).map(|(part, _)| part)
    } else if OVERRIDABLE_CODES.contains(&waiver.code.as_str()) {
        None
    } else {
        pad_gap(&waiver.target)
            .map(|(part, _)| part)
            .or_else(|| own_copper(&waiver.target).map(|(part, _)| part))
    };
    let named: Vec<&str> = own.map_or_else(|| parts.clone(), |part| vec![part]);
    let missing: Vec<&str> = named
        .iter()
        .copied()
        .filter(|part| !board.components.iter().any(|c| c.refdes == *part))
        .collect();
    if parts.is_empty() || !missing.is_empty() {
        out.push(
            DiagnosticBuilder::new(
                "W-SYNTH-OVERRIDE-002",
                Severity::Warning,
                "override names a part the board does not have",
            )
            .location(location)
            .expected("the parts the finding is between, by name, separated by spaces")
            .found(if parts.is_empty() {
                "no part is named".to_string()
            } else {
                format!(
                    "no part named {}; it may have been renamed or removed",
                    missing.join(", ")
                )
            })
            .explanation_url("synth.docs/diagnostics/W-SYNTH-OVERRIDE-002")
            .build(),
        );
        return;
    }
    if let Some(wrong) = window_net_not_the_parts(board, waiver, &location) {
        out.push(wrong);
        return;
    }
    out.push(
        DiagnosticBuilder::new(
            "I-SYNTH-OVERRIDE-003",
            Severity::Info,
            "the author overrides a board finding",
        )
        .location(location)
        .found(format!(
            "{} between {}: {}",
            waiver.code,
            parts.join(" and "),
            waiver.reason
        ))
        .explanation_url("synth.docs/diagnostics/I-SYNTH-OVERRIDE-003")
        .build(),
    );
}

/// Apply the design's recorded waivers to the diagnostics it produced.
///
/// A waived finding keeps its severity and message and gains a [`WaiverNote`](synth_diagnostics::WaiverNote)
/// naming the target and the author's reason; it is never dropped. A waiver
/// cannot accept a blocking finding or a [`UNWAIVABLE_CODES`] entry, and a
/// waiver that matches nothing is reported as stale so a renamed target does
/// not leave a dead exception behind.
pub fn apply_waivers(board: &Board, file: &str, diagnostics: &mut Vec<Diagnostic>) {
    if board.waivers.is_empty() {
        return;
    }
    let mut extra = Vec::new();
    for waiver in &board.waivers {
        if waiver.reason.trim().is_empty() {
            extra.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-WAIVER-003",
                    Severity::Error,
                    "waiver has no reason",
                )
                .location(Location::from_span(file.to_string(), waiver.source_span))
                .expected("a non-empty reason string naming what the design accepts")
                .found(format!(
                    "waive \"{}\" \"{}\" \"\"",
                    waiver.code, waiver.target
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-WAIVER-003")
                .build(),
            );
            continue;
        }
        if waiver.overrides {
            check_override(board, file, waiver, &mut extra);
            continue;
        }
        let mut matched = false;
        let mut unwaivable = false;
        for diagnostic in diagnostics.iter_mut() {
            if diagnostic.code != waiver.code
                || !waiver_matches(diagnostic, &waiver.target, &board.name)
            {
                continue;
            }
            matched = true;
            if diagnostic.severity.is_blocking()
                || UNWAIVABLE_CODES.contains(&diagnostic.code.as_str())
            {
                unwaivable = true;
                continue;
            }
            if diagnostic.waived.is_none() {
                diagnostic.waived = Some(synth_diagnostics::WaiverNote {
                    target: waiver.target.clone(),
                    reason: waiver.reason.clone(),
                });
            }
        }
        if unwaivable {
            extra.push(
                DiagnosticBuilder::new(
                    "E-SYNTH-WAIVER-002",
                    Severity::Error,
                    "waiver names a blocking or unwaivable finding",
                )
                .location(Location::from_span(file.to_string(), waiver.source_span))
                .expected("a warning-class code the author may accept")
                .found(format!(
                    "{} cannot be waived; fix the finding or ask a human to sign it off",
                    waiver.code
                ))
                .explanation_url("synth.docs/diagnostics/E-SYNTH-WAIVER-002")
                .build(),
            );
        }
        if !matched {
            extra.push(
                DiagnosticBuilder::new(
                    "W-SYNTH-WAIVER-001",
                    Severity::Warning,
                    "waiver matches no diagnostic",
                )
                .location(Location::from_span(file.to_string(), waiver.source_span))
                .expected("a code this run reports on the named target")
                .found(format!(
                    "no {} finding on `{}`; the code may be unknown or the target renamed",
                    waiver.code, waiver.target
                ))
                .explanation_url("synth.docs/diagnostics/W-SYNTH-WAIVER-001")
                .build(),
            );
        }
    }
    diagnostics.extend(extra);
}

/// Whether a diagnostic is about `target`: one of its entities names it, or
/// the target appears in the finding's own text.
fn waiver_matches(diagnostic: &Diagnostic, target: &str, board_name: &str) -> bool {
    let entity = |entity: &synth_diagnostics::EntityRef| {
        use synth_diagnostics::EntityRef;
        match entity {
            EntityRef::Pin { component, pin } => {
                component == target || format!("{component}.{pin}") == target
            }
            EntityRef::Component { id } | EntityRef::Constraint { id } => id == target,
            EntityRef::Net { name } | EntityRef::Module { name } => name == target,
        }
    };
    if diagnostic.primary_entity.as_ref().is_some_and(entity)
        || diagnostic.peer_entities.iter().any(entity)
        || diagnostic.entities.iter().any(entity)
    {
        return true;
    }
    // A board-level finding has no component, net or group; its target is the
    // board name.
    if target == board_name && diagnostic.primary_entity.is_none() {
        return true;
    }
    target.len() >= 2
        && [
            Some(diagnostic.title.as_str()),
            diagnostic.message.as_deref(),
            diagnostic.found.as_deref(),
            diagnostic.expected.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|text| names_token(text, target))
}

/// Whether `text` names `target` as a whole token: the characters on either
/// side are not part of an identifier, so `D1` is found in `D1 has no pull-up`
/// and `D1.p2` but not in `D10` or `LED1`.
fn names_token(text: &str, target: &str) -> bool {
    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    text.match_indices(target).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + target.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// [`run_erc`] with an explicit [`ErcConfig`]: the pin-type conflict
/// table and the thresholds the deeper checks use.
pub fn run_erc_with_config(board: &Board, file: &str, config: &ErcConfig) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for rule in all_rules(config) {
        out.extend(rule.check(board, file));
    }

    if let Some(mlp) = PatchMlp::load_default() {
        let codes: Vec<String> = out.iter().map(|d| d.code.clone()).collect();
        let code_refs: Vec<&str> = codes.iter().map(String::as_str).collect();
        for diag in &mut out {
            for patch in &mut diag.suggested_fixes {
                if patch.patch_consequence_preview.is_none() {
                    let kind_str = match &patch.kind {
                        synth_diagnostics::PatchKind::ReplaceRange { .. } => "replace_range",
                        synth_diagnostics::PatchKind::InsertAt { .. } => "insert_at",
                        synth_diagnostics::PatchKind::DeleteRange { .. } => "delete_range",
                        synth_diagnostics::PatchKind::AddStatement { .. } => "add_statement",
                        synth_diagnostics::PatchKind::RemoveStatement { .. } => "remove_statement",
                        synth_diagnostics::PatchKind::SolveSmt { .. } => "solve_smt",
                    };
                    patch.patch_consequence_preview = mlp.predict(&code_refs, kind_str);
                }
            }
        }
    }

    out
}

// -----------------------------------------------------------------------------
// E-SYNTH-CLAIM-001 / W-SYNTH-CLAIM-002 — unsupported board claim
// -----------------------------------------------------------------------------

/// Synth supports no functional-safety or reliability standard, so its
/// allow-list is empty. A claim is rejected before routing/export; an
/// experimental claim is a warning and keeps the release untrusted.
struct ClaimRule;

impl ErcRule for ClaimRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CLAIM-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        const SUPPORTED: &[&str] = &[];
        let mut out = Vec::new();
        for claim in &board.claims {
            if SUPPORTED.contains(&claim.name.as_str()) {
                continue;
            }
            let (code, severity, title) = if claim.experimental {
                (
                    "W-SYNTH-CLAIM-002",
                    Severity::Warning,
                    "experimental claim is not supported by Synth",
                )
            } else {
                (
                    "E-SYNTH-CLAIM-001",
                    Severity::Error,
                    "unsupported safety or reliability claim",
                )
            };
            out.push(
                DiagnosticBuilder::new(code, severity, title)
                    .location(Location::from_span(file.to_string(), claim.source_span))
                    .expected(
                        "a claim Synth can support with its own evidence, or `claim \"…\" experimental`",
                    )
                    .found(format!(
                        "claim `{}` asks for evidence Synth cannot produce: no FMEDA, diagnostic coverage, PFH/PFD, common-cause analysis or functional-safety certification",
                        claim.name
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{code}"))
                    .build(),
            );
        }
        out
    }
}

#[allow(clippy::too_many_lines)] // one entry per rule
fn all_rules(config: &ErcConfig) -> Vec<Box<dyn ErcRule>> {
    vec![
        // Board-shape advisories run first so their estimate reaches the
        // agent before the per-connection findings.
        Box::new(board_estimate::BoardSizeEstimateRule),
        Box::new(board_estimate::HardHintRule),
        Box::new(ClaimRule),
        Box::new(requirements::RequirementsRule),
        Box::new(RequiredPinsConnectedRule),
        Box::new(SingleEndpointNetRule),
        Box::new(NoConnectMismatchRule),
        Box::new(OutputCollisionRule),
        Box::new(NoDriverRule),
        Box::new(OrphanComponentRule),
        Box::new(PowerOutputShortRule),
        Box::new(MissingDecouplingRule),
        Box::new(DecouplingValueRule),
        Box::new(KnowledgeSupportRule),
        Box::new(PowerInputWithoutSourceRule),
        Box::new(UsbDifferentialCapabilityRule),
        Box::new(I2cPeerCapabilityRule),
        Box::new(I2cPullupMissingRule),
        Box::new(SpiPeerCapabilityRule),
        Box::new(MemoryChipSelectPullupRule),
        Box::new(UartPeerCapabilityRule),
        Box::new(DiffPairImpedanceRule),
        Box::new(DiffPairSelfReferenceRule),
        Box::new(RfFeedKeepoutRule),
        Box::new(RfFeedCollisionRule),
        Box::new(ClockSourceCollisionRule),
        Box::new(ClockInputNoSourceRule),
        Box::new(ResetCapabilityFloatingRule),
        Box::new(BootModeFloatingRule),
        Box::new(ProgrammingAccessRule),
        Box::new(AnalogDigitalMixingRule),
        Box::new(PlacementSpacingRangeRule),
        Box::new(KeepoutMissingRadiusRule),
        Box::new(KeepoutZeroRadiusRule),
        Box::new(KeepoutWithoutAnchorRule),
        Box::new(DuplicateRefdesRule),
        Box::new(EmptyRefdesRule),
        Box::new(RefdesFormatRule),
        Box::new(RefdesPrefixRule),
        Box::new(BoardZeroLayersRule),
        Box::new(RequiredProcessOfferedRule {
            via_in_pad_override: config.via_in_pad_override,
        }),
        Box::new(ProcessLayerApplicabilityRule),
        Box::new(ManufacturerNameRecognisedRule),
        Box::new(ManufacturerDefinitionShadowsRule),
        Box::new(LimitsUnderManufacturerRule),
        Box::new(areas::AreaShapeRule),
        Box::new(areas::AreaUnderManufacturerRule),
        Box::new(DeclaredViaGeometryRule),
        Box::new(NetClassImpedanceCurrentRule),
        Box::new(stackup::StackupLayerCountRule),
        Box::new(stackup::StackupAlternationRule),
        Box::new(stackup::StackupNonPositiveRule),
        Box::new(thermal::ComponentThermalRule),
        Box::new(stackup::ImpedanceReferencePlaneRule),
        Box::new(stackup::ImpedanceNotVerifiedRule),
        Box::new(EmptyBoardRule),
        Box::new(UsbCcPullDownRule),
        Box::new(UsbVbusCapacitanceRule),
        Box::new(SpiDirectionRule),
        Box::new(DiffPairBothLegsConnectedRule),
        Box::new(DiffPairNetReuseRule),
        Box::new(DiffPairOnPowerNetRule),
        Box::new(RfFeedImpedanceRule),
        Box::new(impedance::DeclaredWidthRule),
        Box::new(impedance::UnreachableTargetRule),
        Box::new(impedance::StackupImpedanceEnvelopeRule),
        Box::new(impedance::InnerLayerNotVerifiedRule),
        Box::new(ResidualEnergyAnomalyRule),
        Box::new(CrystalLoadCapBalanceRule),
        Box::new(GraphAnomalyDetectorRule::new()),
        Box::new(SchematicInvertedPowerSymbolRule),
        Box::new(SchematicWireCrossingRule),
        Box::new(SchematicDecouplingDistanceRule),
        Box::new(SchematicLongWireRule),
        Box::new(PowerDomainMismatchRule),
        Box::new(SupplyChainRule),
        Box::new(SourcingIdentityRule),
        Box::new(InstanceLcscFormatRule),
        Box::new(UnverifiedPartRule),
        Box::new(DividerRatioRule),
        Box::new(GenericPassiveValueRule),
        // Footprint/pin agreement. Registered after the naming rules so a
        // part reported for other reasons still gets this check.
        Box::new(FootprintPinCrossCheckRule),
        // Phase 6 — deeper ERC.
        Box::new(deep_erc::PinConflictRule::new(config)),
        Box::new(deep_erc::PullupRailMismatchRule::new(config)),
        Box::new(deep_erc::RegulatorInputRangeRule),
        Box::new(deep_erc::ChipSupplyRangeRule),
        Box::new(deep_erc::PowerBudgetRule::new(config)),
        Box::new(deep_erc::PowerSequenceRule),
        Box::new(deep_erc::OperatingEnvelopeRule),
        Box::new(deep_erc::FloatingCmosInputRule),
        Box::new(deep_erc::DanglingPassiveRule),
        Box::new(deep_erc::OpenDrainPullupRule::new(config)),
        Box::new(deep_erc::ConnectorProtectionRule::new(config)),
        Box::new(deep_erc::Rs485TerminationRule),
        Box::new(deep_erc::LedCurrentRule::new(config)),
        Box::new(deep_erc::CaseOnlyNetCollisionRule),
        Box::new(deep_erc::SingleUseLabelRule),
        Box::new(deep_erc::GroundPinOffGroundNetRule),
        Box::new(deep_erc::MultiUnitRailSplitRule),
        Box::new(deep_erc::UnitTagMismatchRule),
        Box::new(deep_erc::PinFunctionSupportRule),
        Box::new(deep_erc::CeramicDcBiasDeratingRule::new(config)),
        Box::new(RegulatorFeedbackOnSwitchNodeRule),
        Box::new(divider_tolerance::FeedbackDividerToleranceRule),
        Box::new(ground_domains::GroundDomainRule),
        Box::new(pours::PourRule),
        Box::new(module_deviations::ModuleDeviationsRule),
    ]
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-001 — required pin must be connected
// -----------------------------------------------------------------------------

struct RequiredPinsConnectedRule;

impl ErcRule for RequiredPinsConnectedRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            for (pin_idx, pin) in part.pins.iter().enumerate() {
                if !pin.required {
                    continue;
                }
                let pid = PinId(pin_idx as u32);
                let connected = board.nets_containing(component.id, pid).next().is_some();
                if !connected {
                    let mut builder = DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "required pin not connected",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected(format!(
                        "pin {} is marked required by part `{}` and must be \
                         connected",
                        component.describe_pin(&pin.name),
                        part.id,
                    ))
                    .found(format!("{} is floating", component.describe_pin(&pin.name)))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()));
                    if let Some(fix) = joins_fix(board, component, part, pin) {
                        builder = builder.suggested_fix(fix);
                    }
                    out.push(builder.build());
                }
            }
        }
        out
    }
}

/// The fix for a floating required pin whose registry entry names the pin it
/// must share a net with (`joins`): wire it to that pin, when that pin is
/// itself wired. The datasheet fixed the net, so nothing is guessed; with the
/// other pin floating too there is no net to join yet, and no fix.
fn joins_fix(
    board: &Board,
    component: &synth_ir::Component,
    part: &synth_registry::Part,
    pin: &synth_registry::Pin,
) -> Option<synth_diagnostics::Patch> {
    let target = pin.joins.as_deref()?;
    let target_idx = part.pins.iter().position(|p| p.name == target)?;
    board
        .nets_containing(component.id, PinId(target_idx as u32))
        .next()?;
    Some(synth_diagnostics::Patch {
        confidence: 0.95,
        rationale: Some(format!(
            "part `{}` puts `{}` on the same net as `{target}`",
            part.id, pin.name
        )),
        patch_consequence_preview: None,
        kind: synth_diagnostics::PatchKind::InsertAt {
            at: component.source_span.byte_end,
            text: format!(
                "\n  connect {}.{} -> {}.{target}",
                component.refdes, pin.name, component.refdes
            ),
        },
    })
}

// -----------------------------------------------------------------------------
// E-SYNTH-USB-001 — USB DP/DN must connect only to peers carrying the
// matching capability
// -----------------------------------------------------------------------------

struct UsbDifferentialCapabilityRule;

impl ErcRule for UsbDifferentialCapabilityRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-USB-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            check_capability_consistency(
                board,
                net.id,
                &[PinCapability::UsbDp, PinCapability::UsbDn],
                &[],
                "USB differential capability mismatch",
                "E-SYNTH-USB-001",
                file,
                &mut out,
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-I2C-001 — every endpoint on an I²C net must be I²C-capable
// -----------------------------------------------------------------------------

struct I2cPeerCapabilityRule;

impl ErcRule for I2cPeerCapabilityRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-I2C-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            check_capability_consistency(
                board,
                net.id,
                &[PinCapability::I2cSda, PinCapability::I2cScl],
                &[
                    PinCapability::Gpio,
                    PinCapability::SpiMosi,
                    PinCapability::SpiMiso,
                    PinCapability::SpiSck,
                    PinCapability::SpiCs,
                    PinCapability::UartTx,
                    PinCapability::UartRx,
                ],
                "I²C endpoint connected to non-I²C pin",
                "E-SYNTH-I2C-001",
                file,
                &mut out,
            );
        }
        out
    }
}

/// Shared helper for protocol rules: if a net carries at least one
/// *dedicated* endpoint for this protocol, every other endpoint must
/// also declare one of the protocol's capabilities.
///
/// "Dedicated" means the endpoint has a capability in `capabilities`
/// AND no capability in `competing` (the other mutually-exclusive
/// protocol families). Muxable pins on an MCU — e.g. an RP2350 GPIO
/// listing `spi_mosi`, `uart_tx`, `i2c_sda` all at once — are not
/// dedicated and therefore do not on their own demand a protocol.
#[allow(clippy::too_many_arguments)]
/// Whether a net is a supply rail or ground: some endpoint drives it
/// as power, or it joins a pin declared as a power/ground reference.
fn net_is_power_rail(board: &Board, net: &synth_ir::Net) -> bool {
    use synth_registry::ElectricalType;
    net.endpoints.iter().any(|e| {
        board.pin(e.component, e.pin).is_some_and(|p| {
            matches!(
                p.electrical_type,
                ElectricalType::PowerOutput
                    | ElectricalType::PowerInput
                    | ElectricalType::GroundReference
            )
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn check_capability_consistency(
    board: &Board,
    net_id: NetId,
    capabilities: &[PinCapability],
    competing: &[PinCapability],
    title: &str,
    code: &str,
    file: &str,
    out: &mut Vec<Diagnostic>,
) {
    let Some(net) = board.net(net_id) else { return };
    // A power rail is never a protocol bus. Multifunction pins are
    // routinely strapped to a rail to select a mode — a quad-SPI
    // flash's `/WP` and `/HOLD` (IO2/IO3, both SPI-capable) tie high
    // for single-SPI operation — which used to make the whole 3V3 net
    // look like an SPI bus and fault every regulator and VDD pin on
    // it. Strapping is configuration, not signalling.
    if net_is_power_rail(board, net) {
        return;
    }
    // A level translator, buffer or isolator channel carries whatever signal
    // it is given: its pin tags neither make a net a bus nor fault it. The
    // TXS0108E tags channels 1-2 for I²C and 3-8 with nothing, so a modem's
    // UART through it was refused either way, and no repair could land.
    let has_dedicated = net.endpoints.iter().any(|e| {
        !endpoint_is_pass_through(board, e.component)
            && endpoint_has_any_capability(board, e.component, e.pin, capabilities)
            && !endpoint_has_any_capability(board, e.component, e.pin, competing)
    });
    if !has_dedicated {
        return;
    }
    for endpoint in &net.endpoints {
        if endpoint_has_any_capability(board, endpoint.component, endpoint.pin, capabilities)
            || endpoint_is_pass_through(board, endpoint.component)
        {
            continue;
        }
        // Passive components (pullup resistors, ESD diodes, decoupling
        // caps) routinely sit on protocol nets without speaking the
        // protocol. Skip them so they don't trigger a false positive.
        if let Some(pin) = board.pin(endpoint.component, endpoint.pin)
            && matches!(pin.electrical_type, synth_registry::ElectricalType::Passive)
        {
            continue;
        }
        let component = board
            .component(endpoint.component)
            .expect("component id from board");
        let pin = board
            .pin(endpoint.component, endpoint.pin)
            .expect("pin id from board");
        let needed: Vec<&'static str> = capabilities.iter().copied().map(cap_name).collect();
        out.push(
            DiagnosticBuilder::new(code, Severity::Error, title)
                .location(Location::from_span(file.to_string(), endpoint.source_span))
                .expected(format!(
                    "every endpoint on net `{}` to carry one of [{}]",
                    net.name,
                    needed.join(", "),
                ))
                .found(format!(
                    "{} on net `{}` carries none of those capabilities",
                    component.describe_pin(&pin.name),
                    net.name,
                ))
                .explanation_url(format!("synth.docs/diagnostics/{code}"))
                .build(),
        );
    }
}

/// Whether the component passes signals through without speaking a protocol:
/// a level translator, buffer, isolator or transceiver.
fn endpoint_is_pass_through(board: &Board, c: ComponentId) -> bool {
    board
        .component(c)
        .and_then(|component| component.part.as_ref())
        .is_some_and(synth_registry::Part::is_level_shifter)
}

pub(crate) fn endpoint_has_any_capability(
    board: &Board,
    c: ComponentId,
    p: PinId,
    caps: &[PinCapability],
) -> bool {
    let Some(pin) = board.pin(c, p) else {
        return false;
    };
    caps.iter().any(|cap| pin.capabilities.contains(cap))
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-002 — net with only one endpoint
// -----------------------------------------------------------------------------

struct SingleEndpointNetRule;

impl ErcRule for SingleEndpointNetRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            // A *declared* name that joins one endpoint is
            // `E-SYNTH-NAME-008`'s case (a label used only once); this
            // rule owns the unnamed auto-net case so exactly one of the
            // two fires.
            if net.name.starts_with("net_") && net.endpoints.len() == 1 {
                let endpoint = &net.endpoints[0];
                let Some(component) = board.component(endpoint.component) else {
                    continue;
                };
                let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
                    continue;
                };
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "net has only one endpoint",
                    )
                    .location(Location::from_span(file.to_string(), endpoint.source_span))
                    .expected("at least two endpoints (a wire must connect something to something)")
                    .found(format!(
                        "net `{}` has only {}",
                        net.name,
                        component.describe_pin(&pin.name),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.7,
                        rationale: Some("wire single-endpoint net".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::InsertAt {
                            at: endpoint.source_span.byte_end,
                            text: " -> R2.p2".into(),
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-003 — no_connect pin participates in a wire
// -----------------------------------------------------------------------------

struct NoConnectMismatchRule;

impl ErcRule for NoConnectMismatchRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            for endpoint in &net.endpoints {
                let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
                    continue;
                };
                if !matches!(pin.electrical_type, ElectricalType::DoNotConnect) {
                    continue;
                }
                let Some(component) = board.component(endpoint.component) else {
                    continue;
                };
                out.push(
                    DiagnosticBuilder::new(self.code(), Severity::Error, "no-connect pin is wired")
                        .location(Location::from_span(file.to_string(), endpoint.source_span))
                        .expected("no-connect pins must not be connected to any net")
                        .found(format!(
                            "{} is declared no_connect on part `{}` but is on net `{}`",
                            component.describe_pin(&pin.name),
                            component.part.as_ref().map_or("?", |p| p.id.as_str()),
                            net.name,
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-001 — required decoupling caps not present on power net
// -----------------------------------------------------------------------------

struct MissingDecouplingRule;

/// The capacitors one `required_decoupling` rule counts, and the nets involved.
struct DecouplingSite<'a> {
    /// The net carrying the rule's pin.
    pin_net: &'a synth_ir::Net,
    /// The net the capacitors sit on: `pin_net`, or the far side of the
    /// series part the rule goes `through`. `None` when that part is absent.
    cap_net: Option<&'a synth_ir::Net>,
    /// The capacitors on `cap_net` that satisfy the rule's shape: any
    /// capacitor on the net, or only those whose other terminal is on the
    /// net of the rule's `to` pin.
    caps: Vec<&'a Component>,
}

/// The net on the far side of a two-pin part of kind `kind` that sits on
/// `net`, other than `component` itself.
fn series_far_net<'a>(
    board: &'a Board,
    component: &Component,
    net: &'a synth_ir::Net,
    kind: &str,
) -> Option<&'a synth_ir::Net> {
    net.endpoints.iter().find_map(|e| {
        if e.component == component.id {
            return None;
        }
        let series = board.component(e.component)?;
        let part = series.part.as_ref()?;
        if part.kind != kind || part.pins.len() != 2 {
            return None;
        }
        let other = PinId(u32::from(e.pin.0 == 0));
        board
            .nets_containing(series.id, other)
            .next()
            .map(|(_, far)| far)
    })
}

/// The highest declared voltage on a non-ground `power_input` pin of
/// `component`, if the design states it.
fn supply_voltage_v(
    board: &Board,
    component: &Component,
    part: &synth_registry::Part,
) -> Option<f64> {
    part.pins
        .iter()
        .enumerate()
        .filter(|(_, pin)| pin.electrical_type == ElectricalType::PowerInput)
        .filter(|(_, pin)| {
            !matches!(
                pin.name.to_lowercase().as_str(),
                "gnd" | "vss" | "vssa" | "vee" | "agnd" | "dgnd" | "vneg"
            )
        })
        .filter_map(|(index, _)| {
            board
                .nets_containing(component.id, PinId(index as u32))
                .next()
                .and_then(|(_, net)| net.voltage)
                .map(synth_ir::Voltage::to_v)
        })
        .reduce(f64::max)
}

/// Locate what a `required_decoupling` rule asks for on `component`. `None`
/// when the rule's pin (or its `to` pin) is floating: `E-SYNTH-CONNECT-001`
/// owns that, so it is not flagged twice.
fn decoupling_site<'a>(
    board: &'a Board,
    component: &Component,
    part: &synth_registry::Part,
    rule: &synth_registry::RequiredDecoupling,
) -> Option<DecouplingSite<'a>> {
    let net_of_pin = |name: &str| {
        let idx = part.pins.iter().position(|p| p.name == name)?;
        board
            .nets_containing(component.id, PinId(idx as u32))
            .next()
    };
    let (_, pin_net) = net_of_pin(&rule.net)?;
    let to_net = match rule.to.as_deref() {
        Some(name) => Some(net_of_pin(name)?.0),
        None => None,
    };
    let cap_net = match rule.through.as_deref() {
        Some(kind) => series_far_net(board, component, pin_net, kind),
        None => Some(pin_net),
    };
    let caps = cap_net.map_or_default(|net| {
        net.endpoints
            .iter()
            .filter_map(|e| {
                let cap = board.component(e.component)?;
                if cap.part.as_ref()?.kind != "capacitor" {
                    return None;
                }
                let Some(want) = to_net else {
                    return Some(cap);
                };
                let other = PinId(u32::from(e.pin.0 == 0));
                let (far, _) = board.nets_containing(cap.id, other).next()?;
                (far == want).then_some(cap)
            })
            .collect()
    });
    Some(DecouplingSite {
        pin_net,
        cap_net,
        caps,
    })
}

fn next_free_refdes_number(board: &Board, prefix: &str) -> i64 {
    board
        .components
        .iter()
        .filter_map(|component| component.refdes.strip_prefix(prefix)?.parse::<i64>().ok())
        .max()
        .unwrap_or(0)
        + 1
}

/// Find the ground pin connected to `component` — a `PowerInput` pin
/// named gnd/vss/... Returns the pin's name, or `None` if the component
/// has no connected ground pin (then the cap cannot be completed).
fn ground_pin_for(board: &Board, component: &Component) -> Option<String> {
    let part = component.part.as_ref()?;
    for (idx, pin) in part.pins.iter().enumerate() {
        if pin.electrical_type != ElectricalType::PowerInput {
            continue;
        }
        let n = pin.name.to_lowercase();
        if matches!(
            n.as_str(),
            "gnd" | "vss" | "vssa" | "vee" | "agnd" | "dgnd" | "vneg"
        ) {
            let pid = PinId(idx as u32);
            if let Some((_, _net)) = board.nets_containing(component.id, pid).next() {
                return Some(pin.name.clone());
            }
        }
    }
    None
}

/// Build a textual patch that inserts `count` decoupling capacitors and
/// their two connects each, right after `component`'s declaration, so
/// the source becomes fixable with a single byte-range patch. Inserted
/// caps carry the manifest `value` (Phase A1: auto-inserted generics
/// must not trip `E-SYNTH-VALUE-001`).
fn decoupling_cap_patch(
    component: &Component,
    net: &str,
    gnd_pin: &str,
    value: &str,
    count: usize,
    next_cap_number: &mut i64,
) -> PatchKind {
    use std::fmt::Write as _;
    let mut text = String::new();
    for _ in 0..count {
        let cap = format!("C{}", *next_cap_number);
        *next_cap_number += 1;
        let _ = writeln!(
            text,
            "\n  component {cap}: capacitor \"c_generic_0603\" value \"{value}\" // auto-inserted decoupling"
        );
        let _ = writeln!(text, "  connect {}.{net} -> {cap}.p1", component.refdes);
        let _ = writeln!(text, "  connect {}.{gnd_pin} -> {cap}.p2", component.refdes);
    }
    PatchKind::InsertAt {
        at: component.source_span.byte_end,
        text,
    }
}

impl ErcRule for MissingDecouplingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::RequiredSupport
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut next_cap_number = next_free_refdes_number(board, "C");
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            for decoupling in &part.required_decoupling {
                // A conditional rule applies only above the stated supply.
                // An unknown rail voltage fails closed (the rule still runs).
                if let Some(threshold) = decoupling.when_supply_over_v
                    && supply_voltage_v(board, component, part).is_some_and(|v| v <= threshold)
                {
                    continue;
                }
                let Some(site) = decoupling_site(board, component, part, decoupling) else {
                    continue;
                };
                let net = site.pin_net;
                let cap_count = site.caps.len();
                let required = decoupling.count as usize;
                if cap_count < required {
                    let mut builder = DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "missing decoupling capacitors",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected(match (&decoupling.to, &decoupling.through) {
                        (Some(to), _) => format!(
                            "{required} capacitor(s) between {} and {}",
                            component.describe_pin(&decoupling.net),
                            component.describe_pin(to),
                        ),
                        (None, Some(kind)) => format!(
                            "{required} capacitor(s) on the net behind the `{kind}` on {}",
                            component.describe_pin(&decoupling.net),
                        ),
                        (None, None) => format!(
                            "{required} capacitor(s) on the net carrying {}",
                            component.describe_pin(&decoupling.net),
                        ),
                    })
                    .found(match (&decoupling.through, site.cap_net) {
                        (Some(kind), None) => format!(
                            "no `{kind}` on net `{}`, so no net to hold the capacitor(s)",
                            net.name,
                        ),
                        (_, Some(cap_net)) => {
                            format!("{cap_count} capacitor(s) found on net `{}`", cap_net.name)
                        }
                        (None, None) => {
                            unreachable!("without `through` the capacitors sit on the pin's net")
                        }
                    })
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .smt_constraint(format!("(assert (>= decoupling_count {required}))"));

                    // Auto-insert the missing cap(s) into the source
                    // when the pin they return to is known: ground, or the
                    // rule's `to` pin. A capacitor behind a series part has
                    // no pin of this part to start from.
                    let return_pin = match decoupling.to.as_deref() {
                        Some(to) => Some(to.to_string()),
                        None if decoupling.through.is_none() => ground_pin_for(board, component),
                        None => None,
                    };
                    if let Some(gnd_pin) = return_pin {
                        let shortfall = required - cap_count;
                        builder = builder.suggested_fix(synth_diagnostics::Patch {
                            confidence: 0.9,
                            rationale: Some(format!(
                                "auto-insert {shortfall} 100nF decoupling cap(s) on {}",
                                component.describe_pin(&decoupling.net),
                            )),
                            patch_consequence_preview: None,
                            kind: decoupling_cap_patch(
                                component,
                                &decoupling.net,
                                &gnd_pin,
                                &decoupling.value,
                                shortfall,
                                &mut next_cap_number,
                            ),
                        });
                    }
                    out.push(builder.build());
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-006 — decoupling capacitance below required value
// -----------------------------------------------------------------------------

/// POWER-001 counts capacitors; this rule weighs them. A part whose
/// manifest requires e.g. `10uF` on `vin` is not decoupled by a lone
/// `100nF` cap even though the count is satisfied. The rule sums the
/// parseable capacitance on the net and warns when the total is below
/// the manifest value. Nets with any unparseable or missing cap value
/// are skipped (topology-only judgement would false-positive on e.g.
/// `4k7`-style strings the value parser rejects); POWER-001 still
/// owns the count check, so nothing is double-flagged.
struct DecouplingValueRule;

impl ErcRule for DecouplingValueRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-006"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            for decoupling in &part.required_decoupling {
                let Some(required_f) = parse_capacitance(&decoupling.value) else {
                    continue;
                };
                let Some(site) = decoupling_site(board, component, part, decoupling) else {
                    // Pin floating — E-SYNTH-CONNECT-001 owns that.
                    continue;
                };
                let Some(net) = site.cap_net else {
                    // The series part is missing — POWER-001 owns that.
                    continue;
                };
                let caps = site.caps;
                if caps.is_empty() {
                    // No caps at all — POWER-001 owns the count check.
                    continue;
                }
                // Any cap whose value cannot be weighed vetoes the
                // judgement for this net: guessing would false-positive.
                let mut total_f = 0.0;
                let mut all_parseable = true;
                for cap in &caps {
                    if let Some(f) = cap.value.as_deref().and_then(parse_capacitance) {
                        total_f += f;
                    } else {
                        all_parseable = false;
                        break;
                    }
                }
                if !all_parseable {
                    continue;
                }
                if total_f < required_f {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Warning,
                            "decoupling capacitance below required value",
                        )
                        .location(Location::from_span(file.to_string(), component.source_span))
                        .expected(format!(
                            "at least {} of decoupling on the net carrying {}",
                            decoupling.value,
                            component.describe_pin(&decoupling.net),
                        ))
                        .found(format!(
                            "{} capacitor(s) totalling {:.3}µF on net `{}`",
                            caps.len(),
                            total_f * 1e6,
                            net.name,
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .smt_constraint(format!(
                            "(assert (>= decoupling_capacitance {required_f:.9}))"
                        ))
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-KG-001 — support circuit missing per the knowledge graph
// -----------------------------------------------------------------------------

/// Runs the circuit-design knowledge graph
/// (`synth-knowledge`, seeded in `knowledge/circuits.toml`) against
/// the board. Each template encodes a production support circuit —
/// switch debounce, switch pull-ups, LED current limiting, IC
/// decoupling, relay flyback — with the *rationale* carried in the
/// template so the diagnostic explains why production hardware needs
/// it. Templates with a non-empty `enforced_by` are catalog-only and
/// skipped (their existing ERC rules own them, e.g. `E-SYNTH-I2C-001`
/// for I²C pull-ups), so nothing is double-flagged.
struct KnowledgeSupportRule;

impl ErcRule for KnowledgeSupportRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-KG-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::RequiredSupport
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let kg = synth_knowledge::KnowledgeGraph::embedded();
        let mut out = Vec::new();
        for violation in synth_knowledge::check_board(board, &kg) {
            let template = kg
                .templates()
                .iter()
                .find(|t| t.id == violation.template_id);
            let mut builder = DiagnosticBuilder::new(
                self.code(),
                violation.severity,
                format!(
                    "missing support circuit `{}`{}",
                    violation.template_id,
                    template.map_or(String::new(), |t| format!(": {}", t.description)),
                ),
            )
            .location(Location::from_span(file.to_string(), violation.span))
            .expected(template.map_or_else(
                || template_description(&violation.template_id),
                |t| t.rationale.clone(),
            ))
            .found(violation.detail)
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()));
            if let Some(fix) = violation.suggested_fix {
                builder = builder.suggested_fix(fix);
            }
            out.push(builder.build());
        }
        out
    }
}

/// Fallback expected-text when a violation references an unknown
/// template (cannot happen with the embedded graph, but keeps the
/// conversion total).
fn template_description(id: &str) -> String {
    format!("production support circuit `{id}` present")
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-002 — two power_output pins shorted on the same net
// -----------------------------------------------------------------------------

struct PowerOutputShortRule;

impl ErcRule for PowerOutputShortRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let outputs: Vec<_> = net
                .endpoints
                .iter()
                .filter_map(|e| {
                    let pin = board.pin(e.component, e.pin)?;
                    if matches!(pin.electrical_type, ElectricalType::PowerOutput) {
                        Some((e.component, e.pin, e.source_span))
                    } else {
                        None
                    }
                })
                .collect();
            if outputs.len() < 2 {
                continue;
            }
            // Multiple power outputs on one net = short. Anchor the
            // diagnostic to the second one (first is the "owner";
            // second is the offender).
            let (c1, p1, _) = outputs[0];
            let (c2, p2, span2) = outputs[1];
            let comp1 = board.component(c1).expect("c1");
            let pin1 = board.pin(c1, p1).expect("p1");
            let comp2 = board.component(c2).expect("c2");
            let pin2 = board.pin(c2, p2).expect("p2");
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "power outputs shorted on the same net",
                )
                .location(Location::from_span(file.to_string(), span2))
                .expected("at most one power_output pin per net")
                .found(format!(
                    "net `{}` carries {} and {}, both power outputs",
                    net.name,
                    comp1.describe_pin(&pin1.name),
                    comp2.describe_pin(&pin2.name),
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-I2C-002 — I²C bus has no pullup resistors
// -----------------------------------------------------------------------------

struct I2cPullupMissingRule;

impl ErcRule for I2cPullupMissingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-I2C-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let competing = [
            PinCapability::Gpio,
            PinCapability::SpiMosi,
            PinCapability::SpiMiso,
            PinCapability::SpiSck,
            PinCapability::SpiCs,
            PinCapability::UartTx,
            PinCapability::UartRx,
        ];
        let mut out = Vec::new();
        for net in &board.nets {
            // Only fire if a dedicated I²C peripheral pin is present:
            // a pin with i2c_sda/i2c_scl and no other mux options.
            let is_i2c = net.endpoints.iter().any(|e| {
                endpoint_has_any_capability(
                    board,
                    e.component,
                    e.pin,
                    &[PinCapability::I2cSda, PinCapability::I2cScl],
                ) && !endpoint_has_any_capability(board, e.component, e.pin, &competing)
            });
            if !is_i2c {
                continue;
            }
            // Count resistors on the net (pullups would be resistors
            // connecting SDA/SCL to a power rail).
            let resistor_count = net
                .endpoints
                .iter()
                .filter(|e| {
                    board
                        .component(e.component)
                        .and_then(|c| c.part.as_ref())
                        .is_some_and(|p| p.kind == "resistor")
                })
                .count();
            if resistor_count == 0 {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "I²C net has no pullup resistor",
                    )
                    .location(Location::from_span(
                        file.to_string(),
                        net.endpoints[0].source_span,
                    ))
                    .expected(format!(
                        "a verified resistor must connect `{}` to a verified power rail; add one pullup on each SDA/SCL net",
                        net.name,
                    ))
                    .found("no resistor component endpoints on this net".to_string())
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-SPI-001 — SPI capability consistency across endpoints
// -----------------------------------------------------------------------------

struct SpiPeerCapabilityRule;

impl ErcRule for SpiPeerCapabilityRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-SPI-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            check_capability_consistency(
                board,
                net.id,
                &[
                    PinCapability::SpiMosi,
                    PinCapability::SpiMiso,
                    PinCapability::SpiSck,
                    PinCapability::SpiCs,
                ],
                &[
                    PinCapability::Gpio,
                    PinCapability::I2cSda,
                    PinCapability::I2cScl,
                    PinCapability::UartTx,
                    PinCapability::UartRx,
                ],
                "SPI endpoint connected to non-SPI pin",
                self.code(),
                file,
                &mut out,
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-SPI-003 — memory chip select floats while the controller is in reset
// -----------------------------------------------------------------------------

struct MemoryChipSelectPullupRule;

impl ErcRule for MemoryChipSelectPullupRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SPI-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            if component.dnp || component_kind(component) != "memory" {
                continue;
            }
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            // An SDRAM has a chip select too, but no serial clock.
            if capability_pin(part, PinCapability::SpiSck).is_none() {
                continue;
            }
            let Some(select) = capability_pin(part, PinCapability::SpiCs) else {
                continue;
            };
            let Some((_, net)) = board.nets_containing(component.id, select).next() else {
                continue;
            };
            // Tied to a rail, or driven by a controller's own flash port,
            // which holds the select itself: neither one floats.
            if net_is_ground(board, net)
                || net_is_supply(board, net)
                || net.endpoints.iter().any(|endpoint| {
                    endpoint.component != component.id
                        && board
                            .pin(endpoint.component, endpoint.pin)
                            .is_some_and(|pin| {
                                pin.electrical_type == ElectricalType::Output
                                    && !pin.capabilities.contains(&PinCapability::Gpio)
                            })
                })
            {
                continue;
            }
            let pin = component.describe_pin(&part.pins[select.0 as usize].name);
            let (message, expected, state) = match pin_strap_bias(board, component.id, select) {
                StrapBias::High => continue,
                StrapBias::Conflict => (
                    "memory chip select is not guaranteed high",
                    format!("only a pull-up, typically 10k, from {pin} to the memory's supply"),
                    "is pulled both up and down, so it is not guaranteed high",
                ),
                StrapBias::Low => (
                    "memory chip select has no pull-up",
                    format!("a resistor, typically 10k, from {pin} to the memory's supply"),
                    "is pulled low",
                ),
                StrapBias::Floating => (
                    "memory chip select has no pull-up",
                    format!("a resistor, typically 10k, from {pin} to the memory's supply"),
                    "floats",
                ),
            };
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    message,
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .primary_entity(EntityRef::Component {
                    id: component.refdes.clone(),
                })
                .expected(expected)
                .found(format!(
                    "{pin} on net `{}` {state} while the controller is in reset or being programmed, so the memory can answer on the shared bus",
                    net.name
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-UART-001 — UART capability consistency across endpoints
// -----------------------------------------------------------------------------

struct UartPeerCapabilityRule;

impl ErcRule for UartPeerCapabilityRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-UART-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            check_capability_consistency(
                board,
                net.id,
                &[PinCapability::UartTx, PinCapability::UartRx],
                &[
                    PinCapability::Gpio,
                    PinCapability::I2cSda,
                    PinCapability::I2cScl,
                    PinCapability::SpiMosi,
                    PinCapability::SpiMiso,
                    PinCapability::SpiSck,
                    PinCapability::SpiCs,
                ],
                "UART endpoint connected to non-UART pin",
                self.code(),
                file,
                &mut out,
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-DIFF-001 — diff_pair declared without impedance constraint
// -----------------------------------------------------------------------------

struct DiffPairImpedanceRule;

impl ErcRule for DiffPairImpedanceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-DIFF-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for dp in &board.diff_pairs {
            if dp.impedance.is_none() {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "differential pair missing impedance constraint",
                    )
                    .location(Location::from_span(file.to_string(), dp.source_span))
                    .expected(format!(
                        "`diff_pair {} {}` to specify an impedance constraint",
                        dp.positive, dp.negative,
                    ))
                    .found("no impedance attribute set".to_string())
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .smt_constraint("(assert (= impedance 90))")
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.90,
                        rationale: Some("add default 90ohm impedance constraint".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::ReplaceRange {
                            range: dp.source_span,
                            replacement: format!(
                                "diff_pair {} {} {{\n    impedance 90ohm\n  }}",
                                dp.positive, dp.negative
                            ),
                        },
                    })
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.85,
                        rationale: Some(
                            "SMT quantitative 90ohm diff pair impedance constraint".into(),
                        ),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::SolveSmt {
                            constraint: "(assert (= impedance 90))".into(),
                            target_range: Some(dp.source_span),
                            replacement_template: Some(format!(
                                "diff_pair {} {} {{\n    impedance {{}}ohm\n  }}",
                                dp.positive, dp.negative
                            )),
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-RF-001 — rf_feed pin present but no keepout declared
// -----------------------------------------------------------------------------

struct RfFeedKeepoutRule;

impl ErcRule for RfFeedKeepoutRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-RF-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        // Find the first rf_feed pin in the design, if any.
        let rf_endpoint = board.components.iter().find_map(|c| {
            let part = c.part.as_ref()?;
            let pin_idx = part
                .pins
                .iter()
                .position(|p| p.capabilities.contains(&PinCapability::RfFeed))?;
            Some((c, &part.pins[pin_idx]))
        });
        let Some((component, pin)) = rf_endpoint else {
            return out;
        };
        if board.keepouts.is_empty() {
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "RF feed without a keepout declaration",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected("at least one `keepout` declaration in the board")
                .found(format!(
                    "pin {} is declared rf_feed but no keepouts exist",
                    component.describe_pin(&pin.name),
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .suggested_fix(synth_diagnostics::Patch {
                    confidence: 0.8,
                    rationale: Some("add default antenna keepout declaration".into()),
                    patch_consequence_preview: None,
                    kind: synth_diagnostics::PatchKind::InsertAt {
                        at: board.source_span.byte_end.saturating_sub(1),
                        text: "  keepout antenna {\n    radius 10mm\n  }\n".into(),
                    },
                })
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-004 — two `output` pins driving the same net
// -----------------------------------------------------------------------------

struct OutputCollisionRule;

impl ErcRule for OutputCollisionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-004"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let outputs: Vec<_> = net
                .endpoints
                .iter()
                .filter(|e| {
                    board
                        .pin(e.component, e.pin)
                        .is_some_and(|p| matches!(p.electrical_type, ElectricalType::Output))
                })
                .collect();
            if outputs.len() < 2 {
                continue;
            }
            let second = outputs[1];
            let comp = board.component(second.component).expect("c");
            let pin = board.pin(second.component, second.pin).expect("p");
            let rx_name = if pin.name.ends_with('d') { "rxd" } else { "rx" };
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "two outputs driving the same net",
                )
                .location(Location::from_span(file.to_string(), second.source_span))
                .expected(format!(
                    "net `{}` to be driven by at most one digital output",
                    net.name,
                ))
                .found(format!(
                    "{} is the {}th output pin on net `{}`",
                    comp.describe_pin(&pin.name),
                    outputs.len(),
                    net.name,
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .suggested_fix(synth_diagnostics::Patch {
                    confidence: 0.8,
                    rationale: Some("change receiving pin to RX".into()),
                    patch_consequence_preview: None,
                    kind: synth_diagnostics::PatchKind::ReplaceRange {
                        range: second.source_span,
                        replacement: format!("{}.{}", comp.refdes, rx_name),
                    },
                })
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-005 — net contains only input pins (no driver)
// -----------------------------------------------------------------------------

struct NoDriverRule;

impl ErcRule for NoDriverRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-005"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            if net.endpoints.len() < 2 {
                continue;
            }
            let all_inputs = net.endpoints.iter().all(|e| {
                board
                    .pin(e.component, e.pin)
                    .is_some_and(|p| matches!(p.electrical_type, ElectricalType::Input))
            });
            if all_inputs {
                let first = &net.endpoints[0];
                let comp = board.component(first.component).expect("c");
                let pin = board.pin(first.component, first.pin).expect("p");
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "net contains only input pins (no driver)",
                    )
                    .location(Location::from_span(file.to_string(), first.source_span))
                    .expected(format!(
                        "at least one driver or passive endpoint on net `{}`",
                        net.name,
                    ))
                    .found(format!(
                        "all {} endpoints on net `{}` are input-only (e.g. {})",
                        net.endpoints.len(),
                        net.name,
                        comp.describe_pin(&pin.name),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.8,
                        rationale: Some("change driving pin to TX".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::ReplaceRange {
                            range: first.source_span,
                            replacement: {
                                let tx_name = if pin.name.ends_with('d') { "txd" } else { "tx" };
                                format!("{}.{}", comp.refdes, tx_name)
                            },
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CONNECT-006 — orphan component (zero connections)
// -----------------------------------------------------------------------------

struct OrphanComponentRule;

impl ErcRule for OrphanComponentRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CONNECT-006"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            // Mechanical parts (mounting holes, fiducials) have no
            // electrical pins by design — never orphaned (Phase D2).
            if is_non_electrical_kind(&component.kind) {
                continue;
            }
            let has_any_connection = board.nets.iter().any(|net| {
                net.endpoints
                    .iter()
                    .any(|endpoint| endpoint.component == component.id)
            });
            if !has_any_connection {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "component has no connections",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected(format!(
                        "component {} to participate in at least one `connect` statement",
                        component.describe(),
                    ))
                    .found("zero pins on this component are wired".to_string())
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-003 — power net has no power_output or power source
// -----------------------------------------------------------------------------

struct PowerInputWithoutSourceRule;

impl ErcRule for PowerInputWithoutSourceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let Some(unpowered) = net.endpoints.iter().find(|e| {
                board
                    .pin(e.component, e.pin)
                    .is_some_and(|p| matches!(p.electrical_type, ElectricalType::PowerInput))
            }) else {
                continue;
            };
            // A USB VBUS sense pin (a modem's or an MCU's) reads the 5 V of the
            // host plugged into it; a test pad on it is where the host's cable
            // lands for a firmware upgrade, so the pad is the source.
            // Only when every supply pin on the net is such a sense: a real
            // supply pin beside one still needs a source on the board.
            let usb_sense = net.endpoints.iter().all(|e| {
                board.pin(e.component, e.pin).is_none_or(|p| {
                    !matches!(p.electrical_type, ElectricalType::PowerInput)
                        || p.capabilities
                            .contains(&synth_registry::PinCapability::UsbVbus)
                })
            });
            let has_source = net.endpoints.iter().any(|e| {
                // A net that reaches the board edge takes its power from off
                // the board, and what supplies it there is not in this source.
                if is_board_edge(board, e.component) {
                    return board.pin(e.component, e.pin).is_none_or(may_bring_power);
                }
                if usb_sense && is_test_pad(board, e.component) {
                    return true;
                }
                board
                    .pin(e.component, e.pin)
                    .is_some_and(|p| match p.electrical_type {
                        ElectricalType::PowerOutput => true,
                        // A passive can carry power onto this net from
                        // somewhere else — a ferrite bead, a fuse and a
                        // series resistor all do — but only when its other
                        // terminal is on a net that could be carrying any.
                        // A decoupling capacitor's far plate is on ground, so
                        // it brings nothing in, and nor does one to a rail:
                        // it blocks direct current. Accepting every passive left
                        // this rule unable to fire on any board that
                        // satisfies E-SYNTH-POWER-001, which is the rule that
                        // demands the decoupling in the first place.
                        ElectricalType::Passive => {
                            passive_reaches_another_rail(board, net.id, e.component)
                        }
                        _ => false,
                    })
            });
            if !has_source {
                let comp = board.component(unpowered.component).expect("c");
                let pin = board.pin(unpowered.component, unpowered.pin).expect("p");
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "power net has no power output source",
                    )
                    .location(Location::from_span(file.to_string(), unpowered.source_span))
                    .expected(format!(
                        "at least one power_output or passive source on net `{}`",
                        net.name,
                    ))
                    .found(format!(
                        "net `{}` carries power_input pin {} but no power source",
                        net.name,
                        comp.describe_pin(&pin.name),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    // No suggested fix: which rail, or ground, this pin belongs on
                    // is in its datasheet, and a guess here gets wired.
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-DIFF-002 — diff_pair declared with positive == negative
// -----------------------------------------------------------------------------

struct DiffPairSelfReferenceRule;

impl ErcRule for DiffPairSelfReferenceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-DIFF-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for dp in &board.diff_pairs {
            if dp.positive == dp.negative {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "differential pair refers to the same net twice",
                    )
                    .location(Location::from_span(file.to_string(), dp.source_span))
                    .expected("two distinct net names for the positive and negative members")
                    .found(format!(
                        "`diff_pair {} {}` uses one net for both legs",
                        dp.positive, dp.negative,
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.8,
                        rationale: Some("delete self-referencing diff_pair declaration".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::DeleteRange {
                            range: dp.source_span,
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-RF-002 — multiple rf_feed pins on the same net
// -----------------------------------------------------------------------------

struct RfFeedCollisionRule;

impl ErcRule for RfFeedCollisionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-RF-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            let feeds: Vec<_> = net
                .endpoints
                .iter()
                .filter(|e| {
                    endpoint_has_any_capability(board, e.component, e.pin, &[PinCapability::RfFeed])
                })
                .collect();
            // An RF net is point to point: one radio's feed to one antenna's,
            // or to the connector a cable antenna screws onto. Both ends carry
            // `rf_feed`, so two feeds is the ordinary link; two radios, or two
            // antennas, on one net is the fault.
            let (antenna_side, radio_side): (Vec<&synth_ir::NetEndpoint>, Vec<_>) = feeds
                .iter()
                .copied()
                .partition(|e| is_antenna_end(board, e.component));
            let (crowded, side) = if radio_side.len() > 1 {
                (&radio_side, "radio")
            } else if antenna_side.len() > 1 {
                (&antenna_side, "antenna")
            } else {
                continue;
            };
            let second = crowded[1];
            let comp = board.component(second.component).expect("c");
            let pin = board.pin(second.component, second.pin).expect("p");
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "multiple RF feeds on the same net",
                )
                .location(Location::from_span(file.to_string(), second.source_span))
                .expected(format!(
                    "one radio feed and one antenna (or antenna connector) on net `{}`",
                    net.name,
                ))
                .found(format!(
                    "{} is one of {} {} feeds on this net",
                    comp.describe_pin(&pin.name),
                    crowded.len(),
                    side,
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CLOCK-001 — multiple clock_output pins on the same net
// -----------------------------------------------------------------------------

struct ClockSourceCollisionRule;

impl ErcRule for ClockSourceCollisionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CLOCK-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Clock
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            let outputs: Vec<_> = net
                .endpoints
                .iter()
                .filter(|e| {
                    endpoint_has_any_capability(
                        board,
                        e.component,
                        e.pin,
                        &[PinCapability::ClockOutput],
                    )
                })
                .collect();
            if outputs.len() < 2 {
                continue;
            }
            let second = outputs[1];
            let comp = board.component(second.component).expect("c");
            let pin = board.pin(second.component, second.pin).expect("p");
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "multiple clock sources on the same net",
                )
                .location(Location::from_span(file.to_string(), second.source_span))
                .expected(format!(
                    "at most one clock_output endpoint on net `{}`",
                    net.name,
                ))
                .found(format!(
                    "{} is the {}th clock_output pin on net `{}`",
                    comp.describe_pin(&pin.name),
                    outputs.len(),
                    net.name,
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CLOCK-002 — clock_input pin has no clock_output or oscillator
// -----------------------------------------------------------------------------

/// Part kinds that put a net on the edge of the board.
///
/// A net that reaches one of these leaves the design, and what drives it on
/// the other side is not in the source Synth is reading. `E-SYNTH-ESD-001`
/// already uses this notion for its own reason, in `deep_erc`.
pub(crate) const BOARD_EDGE_KINDS: [&str; 3] = ["connector", "jack", "receptacle"];

/// Whether any endpoint of `net` is something that drives a clock: a pin
/// declaring `clock_output`, a crystal or oscillator, or the board edge.
///
/// A connector counts, and not as a courtesy: a mezzanine, a memory card and
/// a daughterboard are all clocked by whatever they plug into, so the source
/// is real and simply off the board. Without this the rule asks a correct
/// design to add an oscillator, which would make it wrong — a card that
/// generates its own clock is not synchronous with the host reading it.
fn net_carries_clock_source(board: &Board, net: &synth_ir::Net) -> bool {
    net.endpoints.iter().any(|e| {
        endpoint_has_any_capability(board, e.component, e.pin, &[PinCapability::ClockOutput])
            || board
                .component(e.component)
                .and_then(|c| c.part.as_ref())
                .is_some_and(|p| {
                    p.kind == "crystal"
                        || p.kind == "oscillator"
                        || BOARD_EDGE_KINDS.contains(&p.kind.as_str())
                })
    })
}

/// A two-terminal part a signal passes *through*: a series resistor, a
/// ferrite bead, an inductor or a link.
///
/// Deliberately not a capacitor, whose second terminal is a return rather
/// than a continuation of the signal.
fn is_two_terminal_passive(board: &Board, id: ComponentId) -> bool {
    board.component(id).is_some_and(|c| {
        c.part.as_ref().is_some_and(|p| {
            matches!(p.kind.as_str(), "resistor" | "inductor" | "filter") && p.pins.len() == 2
        })
    })
}

struct ClockInputNoSourceRule;

impl ErcRule for ClockInputNoSourceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CLOCK-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Clock
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            let has_input = net.endpoints.iter().any(|e| {
                endpoint_has_any_capability(board, e.component, e.pin, &[PinCapability::ClockInput])
            });
            if !has_input {
                continue;
            }
            // A connector counts, and not as a courtesy: a mezzanine, a
            // memory card and a daughterboard are all clocked by whatever
            // they plug into, so the source is real and simply off the board.
            // Without this the rule asks a correct design to add an
            // oscillator, which would make it wrong — a card that generates
            // its own clock is not synchronous with the host reading it.
            let has_output = net_carries_clock_source(board, net)
                // A damped clock is the same situation one resistor further
                // away. An unbuffered memory module puts 22 ohms in series at
                // the source of its clock and command lines, which splits
                // each line into a stub carrying the source and a branch
                // carrying the loads — so the branch's source is on the other
                // terminal of the passive, exactly as `E-SYNTH-POWER-003`
                // already allows for a rail arriving through a bead or a
                // fuse. One terminal is as far as this looks: a rule that
                // walked further would eventually call a decoupling capacitor
                // a clock source.
                || net.endpoints.iter().any(|e| {
                    is_two_terminal_passive(board, e.component)
                        && board
                            .component(e.component)
                            .and_then(|c| c.part.as_ref())
                            .is_some_and(|part| {
                                (0..part.pins.len()).any(|idx| {
                                    board
                                        .nets_containing(
                                            e.component,
                                            PinId(u32::try_from(idx).unwrap_or(u32::MAX)),
                                        )
                                        .any(|(id, other)| {
                                            // A pull-up is not a series
                                            // element. Both topologies look
                                            // identical from here -- a
                                            // resistor with the clock input
                                            // on one terminal and something
                                            // the board edge feeds on the
                                            // other -- and the rail is what
                                            // tells them apart. A supply is
                                            // not a clock however it got onto
                                            // the board, so a clock input
                                            // whose only neighbour is a
                                            // resistor to 3V3 is still driven
                                            // by nothing, and this rule still
                                            // has to say so.
                                            id != net.id
                                                && !net_is_power_rail(board, other)
                                                && net_carries_clock_source(board, other)
                                        })
                                })
                            })
                });
            if !has_output {
                let first = &net.endpoints[0];
                let comp = board.component(first.component).expect("c");
                let pin = board.pin(first.component, first.pin).expect("p");
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "clock input has no clock source",
                    )
                    .location(Location::from_span(file.to_string(), first.source_span))
                    .expected(format!(
                        "a clock_output pin, crystal, or oscillator on net `{}`",
                        net.name,
                    ))
                    .found(format!(
                        "net `{}` carries clock_input {} but no clock source",
                        net.name,
                        comp.describe_pin(&pin.name),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-RESET-001 — reset capability pin is floating
// -----------------------------------------------------------------------------

struct ResetCapabilityFloatingRule;

impl ErcRule for ResetCapabilityFloatingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-RESET-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Reset
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            for (idx, pin) in part.pins.iter().enumerate() {
                if !pin.capabilities.contains(&PinCapability::Reset) {
                    continue;
                }
                if pin.required {
                    continue; // CONNECT-001 handles this.
                }
                // A reset the part holds high inside (the BG95's RESET_N is
                // its PWRKEY, at 1.5 V) may be left open, as its datasheet says.
                if pin.internal_pull.is_some() {
                    continue;
                }
                let pid = PinId(idx as u32);
                let connected = board.nets_containing(component.id, pid).next().is_some();
                if !connected {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Error,
                            "floating reset pin",
                        )
                        .location(Location::from_span(file.to_string(), component.source_span))
                        .expected(format!(
                            "pin {} (reset capability) to be connected to a pull-up or reset button",
                            component.describe_pin(&pin.name),
                        ))
                        .found(format!("{} is floating", component.describe_pin(&pin.name)))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-BOOT-001 — boot_mode capability pin is floating
// -----------------------------------------------------------------------------

struct BootModeFloatingRule;

impl ErcRule for BootModeFloatingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-BOOT-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Boot
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            for (idx, pin) in part.pins.iter().enumerate() {
                if !pin.capabilities.contains(&PinCapability::BootMode) {
                    continue;
                }
                if pin.required {
                    continue;
                }
                let pid = PinId(idx as u32);
                let connected = board.nets_containing(component.id, pid).next().is_some();
                if !connected {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Warning,
                            "boot mode pin floating",
                        )
                        .location(Location::from_span(file.to_string(), component.source_span))
                        .expected(format!(
                            "pin {} (boot_mode capability) to be strapped high or low",
                            component.describe_pin(&pin.name),
                        ))
                        .found(format!("{} is floating", component.describe_pin(&pin.name)))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PROG-001 / E-SYNTH-PROG-002 — no reachable programming interface
// -----------------------------------------------------------------------------

/// Component kinds that put a signal where a person, probe or cable can reach
/// it. A programming interface on any of these is usable; one that stops at a
/// resistor, capacitor or the MCU itself is not.
const PROGRAMMING_ACCESS_KINDS: &[&str] = &[
    "connector",
    "jack",
    "receptacle",
    "testpoint",
    "test_point",
    "header",
];

/// Access kinds plus parts a person can operate to select a boot level. A
/// switch or jumper on the boot pin is a valid boot-mode select, even though
/// it is not a connector.
const PROGRAMMING_SELECTABLE_KINDS: &[&str] = &[
    "connector",
    "jack",
    "receptacle",
    "testpoint",
    "test_point",
    "header",
    "switch",
    "jumper",
];

fn component_kind(component: &Component) -> &str {
    component
        .part
        .as_ref()
        .map_or(component.kind.as_str(), |part| part.kind.as_str())
}

fn programming_access_kind(component: &Component) -> bool {
    PROGRAMMING_ACCESS_KINDS.contains(&component_kind(component))
}

fn programming_selectable_kind(component: &Component) -> bool {
    PROGRAMMING_SELECTABLE_KINDS.contains(&component_kind(component))
}

fn is_series_resistor(component: &Component) -> bool {
    component_kind(component) == "resistor"
        && component
            .part
            .as_ref()
            .is_some_and(|part| part.pins.len() == 2)
}

/// A supply or ground net: one declared as a rail (`power "NAME" <voltage>`)
/// or one a power or ground pin sits on. Decided from pin electrical types,
/// not the net's name, so a signal net whose name happens to contain `vdd`
/// or `vbus` is still followed.
fn net_is_supply(board: &Board, net: &synth_ir::Net) -> bool {
    net.voltage.is_some()
        || net.endpoints.iter().any(|endpoint| {
            board
                .pin(endpoint.component, endpoint.pin)
                .is_some_and(|pin| pin.electrical_type.is_power())
        })
}

/// Whether `net` reaches a programming access point, optionally following a
/// series resistor. A pull-up or pull-down to a rail is not a programming
/// path: the traversal refuses to cross into a supply net.
fn net_reaches_programming(
    board: &Board,
    net_id: NetId,
    selectable: bool,
    visited: &mut std::collections::BTreeSet<NetId>,
    depth: u8,
) -> bool {
    if depth > 8 || !visited.insert(net_id) {
        return false;
    }
    let Some(net) = board.net(net_id) else {
        return false;
    };

    for endpoint in &net.endpoints {
        let Some(component) = board.component(endpoint.component) else {
            continue;
        };
        if programming_access_kind(component)
            || (selectable && programming_selectable_kind(component))
        {
            return true;
        }
    }

    for endpoint in &net.endpoints {
        let Some(component) = board.component(endpoint.component) else {
            continue;
        };
        if !is_series_resistor(component) {
            continue;
        }
        let other_pin = if endpoint.pin.0 == 0 {
            PinId(1)
        } else {
            PinId(0)
        };
        let Some((linked_id, linked_net)) = board.nets_containing(component.id, other_pin).next()
        else {
            continue;
        };
        if net_is_supply(board, linked_net) {
            continue;
        }
        if net_reaches_programming(board, linked_id, selectable, visited, depth + 1) {
            return true;
        }
    }

    false
}

fn pin_reaches_programming(
    board: &Board,
    component: ComponentId,
    pin: PinId,
    selectable: bool,
) -> bool {
    for (net_id, _) in board.nets_containing(component, pin) {
        let mut visited = std::collections::BTreeSet::new();
        if net_reaches_programming(board, net_id, selectable, &mut visited, 0) {
            return true;
        }
    }
    false
}

/// A ground net: a `GroundReference` pin sits on it, it is the net the
/// board names `GND` (the name `power "GND" 0v` and bare `"GND"` strings in
/// `connect` both produce it, often with no ground pin on the segment a
/// pull resistor lands on), or it is a rail declared at 0 V under any name
/// (`power "VSS" 0v`). The 0 V case must win over `net_is_supply`, which
/// treats every declared-voltage net as a supply.
fn net_is_ground(board: &Board, net: &synth_ir::Net) -> bool {
    net.name == "GND"
        || net.voltage.is_some_and(|v| v.to_v() == 0.0)
        || net.endpoints.iter().any(|endpoint| {
            board
                .pin(endpoint.component, endpoint.pin)
                .is_some_and(|pin| pin.electrical_type == ElectricalType::GroundReference)
        })
}

/// How a boot strap pin's net is biased at reset, following series
/// resistors (a pull-up/pull-down is the normal way a strap gets its
/// level). `Conflict` means the net reaches both rails (e.g. a divider),
/// so its level is not defined by the topology alone. A rail ends the walk:
/// what else hangs off it (another part's divider) does not bias this pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrapBias {
    Low,
    High,
    Floating,
    Conflict,
}

fn pin_strap_bias(board: &Board, component: ComponentId, pin: PinId) -> StrapBias {
    use std::collections::BTreeSet;
    let mut low = false;
    let mut high = false;
    let mut visited = BTreeSet::new();
    let mut stack: Vec<(NetId, u8)> = board
        .nets_containing(component, pin)
        .map(|(net_id, _net)| (net_id, 0))
        .collect();
    while let Some((net_id, depth)) = stack.pop() {
        if !visited.insert(net_id) {
            continue;
        }
        let Some(net) = board.net(net_id) else {
            continue;
        };
        if net_is_ground(board, net) {
            low = true;
            continue;
        }
        if net_is_supply(board, net) {
            high = true;
            continue;
        }
        if depth >= 4 {
            continue;
        }
        for endpoint in &net.endpoints {
            let Some(resistor) = board.component(endpoint.component) else {
                continue;
            };
            if !is_series_resistor(resistor) {
                continue;
            }
            let other_pin = if endpoint.pin.0 == 0 {
                PinId(1)
            } else {
                PinId(0)
            };
            if let Some((linked_id, _linked)) = board.nets_containing(resistor.id, other_pin).next()
            {
                stack.push((linked_id, depth + 1));
            }
        }
    }
    match (low, high) {
        (true, true) => StrapBias::Conflict,
        (true, false) => StrapBias::Low,
        (false, true) => StrapBias::High,
        (false, false) => StrapBias::Floating,
    }
}

/// One requirement a boot strap pin imposes on the UART-bootloader path:
/// a mode-select pin must be externally selectable, a level strap must be
/// biased to its reset level, and a low-or-floating strap must not be
/// pulled high.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StrapRequirement {
    Selectable,
    DefinedLow,
    DefinedHigh,
    NotHigh,
}

fn capability_pin(part: &synth_registry::Part, capability: PinCapability) -> Option<PinId> {
    part.pins
        .iter()
        .position(|pin| pin.capabilities.contains(&capability))
        .map(|index| PinId(index as u32))
}

fn part_label(part: &synth_registry::Part) -> String {
    part.mpn.clone().unwrap_or_else(|| part.id.to_string())
}

/// A board can be programmed before assembly, socketed, or programmed on a
/// fixture. That is a legitimate choice, but it has to be explicit: the board
/// records a waiver on the MCU's refdes for the code the rule would emit, so
/// one waiver covers one MCU and not every MCU on the board. The finding stays
/// visible as information and carries the author's reason.
struct ProgrammingAccessRule;

impl ErcRule for ProgrammingAccessRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PROG-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Boot
    }

    #[allow(clippy::too_many_lines)]
    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();

        for component in &board.components {
            // Programming access is a provisioning obligation for parts that
            // will be fitted. A DNI MCU has no on-board programming path to
            // validate in this population; the named variant remains subject
            // to the ordinary checks when that MCU is populated.
            if component.dnp {
                continue;
            }
            let Some(part) = component.part.as_ref() else {
                continue;
            };

            let swdio = capability_pin(part, PinCapability::Swdio);
            let swclk = capability_pin(part, PinCapability::Swclk);
            let isp_mosi = capability_pin(part, PinCapability::IspMosi);
            let isp_miso = capability_pin(part, PinCapability::IspMiso);
            let isp_sck = capability_pin(part, PinCapability::IspSck);
            let isp_reset = capability_pin(part, PinCapability::IspReset);
            let boot_uart_tx = capability_pin(part, PinCapability::BootUartTx);
            let boot_uart_rx = capability_pin(part, PinCapability::BootUartRx);
            let usb_d_plus = capability_pin(part, PinCapability::BootUsbDp);
            let usb_d_minus = capability_pin(part, PinCapability::BootUsbDn);
            // Every requirement the UART path's boot straps impose. A
            // `boot_mode` pin must be externally selectable (the user
            // asserts the download level, e.g. ESP32-C3 GPIO9); a
            // `boot_strap_low`/`boot_strap_high` pin must be biased to that
            // level at reset (pull-up/pull-down or a tie) but need not be
            // selectable (ESP32-C3 GPIO8 high); a
            // `boot_strap_low_or_floating` pin must not be pulled high
            // (classic ESP32 GPIO2). Checking only the first `boot_mode`
            // pin, or requiring every strap to be selectable, both reject
            // or pass the wrong boards.
            let boot_requirements: Vec<(PinId, StrapRequirement)> = part
                .pins
                .iter()
                .enumerate()
                .flat_map(|(index, pin)| {
                    let pin_id = PinId(index as u32);
                    let mut reqs = Vec::new();
                    if pin.capabilities.contains(&PinCapability::BootMode) {
                        reqs.push((pin_id, StrapRequirement::Selectable));
                    }
                    if pin.capabilities.contains(&PinCapability::BootStrapLow) {
                        reqs.push((pin_id, StrapRequirement::DefinedLow));
                    }
                    if pin.capabilities.contains(&PinCapability::BootStrapHigh) {
                        reqs.push((pin_id, StrapRequirement::DefinedHigh));
                    }
                    if pin
                        .capabilities
                        .contains(&PinCapability::BootStrapLowOrFloating)
                    {
                        reqs.push((pin_id, StrapRequirement::NotHigh));
                    }
                    reqs
                })
                .collect();

            let has_swd = swdio.is_some() && swclk.is_some();
            let has_isp = isp_mosi.is_some()
                && isp_miso.is_some()
                && isp_sck.is_some()
                && isp_reset.is_some();
            let has_uart = boot_uart_tx.is_some() && boot_uart_rx.is_some();
            let has_usb = usb_d_plus.is_some() && usb_d_minus.is_some();
            if !has_swd && !has_isp && !has_uart && !has_usb {
                continue;
            }

            // A ROM USB bootloader needs no boot strap: the host resets the
            // part into download mode over USB itself. D+ and D- must both
            // leave the board, through series resistors if there are any.
            let usb_ok = match (usb_d_plus, usb_d_minus) {
                (Some(dp), Some(dn)) => {
                    pin_reaches_programming(board, component.id, dp, false)
                        && pin_reaches_programming(board, component.id, dn, false)
                }
                _ => false,
            };

            let swd_ok = match (swdio, swclk) {
                (Some(swdio), Some(swclk)) => {
                    pin_reaches_programming(board, component.id, swdio, false)
                        && pin_reaches_programming(board, component.id, swclk, false)
                }
                _ => false,
            };
            let isp_ok = match (isp_mosi, isp_miso, isp_sck, isp_reset) {
                (Some(mosi), Some(miso), Some(sck), Some(reset)) => {
                    pin_reaches_programming(board, component.id, mosi, false)
                        && pin_reaches_programming(board, component.id, miso, false)
                        && pin_reaches_programming(board, component.id, sck, false)
                        && pin_reaches_programming(board, component.id, reset, false)
                }
                _ => false,
            };
            let mut strap_failures: Vec<String> = Vec::new();
            if has_uart {
                for (pin, requirement) in &boot_requirements {
                    let name = &part.pins[pin.0 as usize].name;
                    let net_name = board
                        .nets_containing(component.id, *pin)
                        .next()
                        .map_or_else(|| "unconnected".to_string(), |(_, net)| net.name.clone());
                    let failure = match requirement {
                        StrapRequirement::Selectable
                            if !pin_reaches_programming(board, component.id, *pin, true) =>
                        {
                            Some(format!(
                                "boot strap `{name}` on net `{net_name}` is not selectable: no jumper, switch, header or test pad can drive it"
                            ))
                        }
                        StrapRequirement::DefinedLow
                            if pin_strap_bias(board, component.id, *pin) != StrapBias::Low =>
                        {
                            Some(format!(
                                "boot strap `{name}` on net `{net_name}` must be low at reset but is not pulled down"
                            ))
                        }
                        StrapRequirement::DefinedHigh
                            if pin_strap_bias(board, component.id, *pin) != StrapBias::High =>
                        {
                            Some(format!(
                                "boot strap `{name}` on net `{net_name}` must be high at reset but is not pulled up"
                            ))
                        }
                        StrapRequirement::NotHigh
                            if matches!(
                                pin_strap_bias(board, component.id, *pin),
                                StrapBias::High | StrapBias::Conflict
                            ) =>
                        {
                            Some(format!(
                                "boot strap `{name}` on net `{net_name}` must not be high at reset but is pulled up"
                            ))
                        }
                        _ => None,
                    };
                    if let Some(failure) = failure {
                        strap_failures.push(failure);
                    }
                }
            }
            let boot_selectable = !boot_requirements.is_empty() && strap_failures.is_empty();
            let uart_pins_reachable = match (boot_uart_tx, boot_uart_rx) {
                (Some(tx), Some(rx)) => {
                    pin_reaches_programming(board, component.id, tx, false)
                        && pin_reaches_programming(board, component.id, rx, false)
                }
                _ => false,
            };
            let uart_ok = uart_pins_reachable && boot_selectable;

            if swd_ok || isp_ok || uart_ok || usb_ok {
                continue;
            }

            let mut declared = Vec::new();
            if has_swd {
                declared.push("SWD");
            }
            if has_isp {
                declared.push("ISP");
            }
            if has_uart {
                declared.push("UART bootloader");
            }
            if has_usb {
                declared.push("USB bootloader");
            }
            let declared = declared.join(", ");
            let label = part_label(part);

            let (code, title, expected, found) = if uart_pins_reachable {
                let detail = if boot_requirements.is_empty() {
                    "no boot strap pin is declared".to_string()
                } else {
                    strap_failures.join("; ")
                };
                (
                    "E-SYNTH-PROG-002",
                    "programming interface cannot select boot mode",
                    "mode-select boot straps on a jumper, switch, header or test pad and level straps biased to their reset level with a pull-up or pull-down, not floating and not pulled the wrong way",
                    format!(
                        "{} ({}) exposes UART bootloader TX/RX on an external connector, but {}",
                        component.refdes, label, detail
                    ),
                )
            } else {
                (
                    "E-SYNTH-PROG-001",
                    "MCU has no reachable programming interface",
                    "SWDIO/SWCLK, ISP MOSI/MISO/SCK/RESET, UART bootloader TX/RX, or USB bootloader D+/D- on a connector or test pads",
                    format!(
                        "{} ({}) declares {} but no complete path reaches an external connector or test pad",
                        component.refdes, label, declared
                    ),
                )
            };

            let exemption = board.waivers.iter().find(|waiver| {
                waiver.code == code
                    && waiver.target == component.refdes
                    && !waiver.reason.trim().is_empty()
            });
            if let Some(waiver) = exemption {
                out.push(
                    DiagnosticBuilder::new(
                        code,
                        Severity::Info,
                        "programming access exemption recorded",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .primary_entity(EntityRef::Component {
                        id: component.refdes.clone(),
                    })
                    .expected(
                        "a programming exemption naming the MCU's refdes and stating why no onboard access is needed",
                    )
                    .found(format!("{}; exemption: {}", found, waiver.reason))
                    .explanation_url(format!("synth.docs/diagnostics/{code}"))
                    .build(),
                );
            } else {
                out.push(
                    DiagnosticBuilder::new(code, Severity::Error, title)
                        .location(Location::from_span(file.to_string(), component.source_span))
                        .primary_entity(EntityRef::Component {
                            id: component.refdes.clone(),
                        })
                        .expected(expected)
                        .found(found)
                        .explanation_url(format!("synth.docs/diagnostics/{code}"))
                        .build(),
                );
            }
        }

        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-ANALOG-001 — analog pin sharing a net with a digital output
// -----------------------------------------------------------------------------

struct AnalogDigitalMixingRule;

impl ErcRule for AnalogDigitalMixingRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-ANALOG-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Analog
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let analog: Option<&_> = net.endpoints.iter().find(|e| {
                board
                    .pin(e.component, e.pin)
                    .is_some_and(|p| matches!(p.electrical_type, ElectricalType::Analog))
            });
            let digital: Option<&_> = net.endpoints.iter().find(|e| {
                board
                    .pin(e.component, e.pin)
                    .is_some_and(|p| matches!(p.electrical_type, ElectricalType::Output))
            });
            if let (Some(analog), Some(digital)) = (analog, digital) {
                let a_comp = board.component(analog.component).expect("ac");
                let a_pin = board.pin(analog.component, analog.pin).expect("ap");
                let d_comp = board.component(digital.component).expect("dc");
                let d_pin = board.pin(digital.component, digital.pin).expect("dp");
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "analog and digital output share a net",
                    )
                    .location(Location::from_span(file.to_string(), analog.source_span))
                    .expected(format!(
                        "analog pin {} to connect to an analog signal, not a digital output",
                        a_comp.describe_pin(&a_pin.name),
                    ))
                    .found(format!(
                        "{} (analog) shares net `{}` with {} (digital output)",
                        a_comp.describe_pin(&a_pin.name),
                        net.name,
                        d_comp.describe_pin(&d_pin.name),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-KEEPOUT-001 — keepout declaration with no radius
// -----------------------------------------------------------------------------

struct KeepoutMissingRadiusRule;

impl ErcRule for KeepoutMissingRadiusRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-KEEPOUT-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for ko in &board.keepouts {
            if ko.radius.is_none() {
                out.push(
                    DiagnosticBuilder::new(self.code(), Severity::Error, "keepout has no radius")
                        .location(Location::from_span(file.to_string(), ko.source_span))
                        .expected(format!(
                            "`keepout {}` to specify a positive radius",
                            ko.name
                        ))
                        .found("no radius attribute set".to_string())
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .suggested_fix(synth_diagnostics::Patch {
                            confidence: 0.8,
                            rationale: Some("add default 10mm radius constraint".into()),
                            patch_consequence_preview: None,
                            kind: synth_diagnostics::PatchKind::ReplaceRange {
                                range: ko.source_span,
                                replacement: format!(
                                    "keepout {} {{\n    radius 10mm\n  }}",
                                    ko.name
                                ),
                            },
                        })
                        .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-KEEPOUT-002 — keepout with non-positive radius
// -----------------------------------------------------------------------------

/// Least and greatest `placement { spacing }` the placer is tuned for, in mm.
const SPACING_RANGE_MM: (f64, f64) = (1.0, 5.0);

/// The board's spacing when it is outside `SPACING_RANGE_MM`, in mm.
///
/// Callers without the ERC pass (`synth place`, `synth route`) use this to
/// fail the same way `export-kicad` does instead of silently placing with a
/// value the export would reject.
#[must_use]
pub fn placement_spacing_out_of_range(board: &synth_ir::Board) -> Option<f64> {
    let mm = synth_geometry::nm_to_mm(board.placement_spacing_nm?);
    let (low, high) = SPACING_RANGE_MM;
    (!(low..=high).contains(&mm)).then_some(mm)
}

struct PlacementSpacingRangeRule;

impl ErcRule for PlacementSpacingRangeRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PLACE-005"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let Some(nm) = board.placement_spacing_nm else {
            return Vec::new();
        };
        let mm = synth_geometry::nm_to_mm(nm);
        let (low, high) = SPACING_RANGE_MM;
        if (low..=high).contains(&mm) {
            return Vec::new();
        }
        vec![DiagnosticBuilder::new(
            self.code(),
            Severity::Error,
            format!(
                "placement spacing {mm} mm is outside the supported range {low:.1} mm to {high:.1} mm"
            ),
        )
        .location(Location::from_span(file.to_string(), synth_diagnostics::Span::new(0, 0)))
        .expected(format!("a spacing from {low:.1} mm to {high:.1} mm"))
        .found(format!("{mm} mm"))
        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
        .build()]
    }
}

struct KeepoutZeroRadiusRule;

impl ErcRule for KeepoutZeroRadiusRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-KEEPOUT-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for ko in &board.keepouts {
            if let Some(radius) = ko.radius
                && radius.0 <= 0
            {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "keepout has non-positive radius",
                    )
                    .location(Location::from_span(file.to_string(), ko.source_span))
                    .expected(format!(
                        "`keepout {}` to specify a strictly positive radius",
                        ko.name,
                    ))
                    .found(format!("radius = {}nm", radius.0))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.8,
                        rationale: Some("set positive 10mm radius constraint".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::ReplaceRange {
                            range: ko.source_span,
                            replacement: format!("keepout {} {{\n    radius 10mm\n  }}", ko.name),
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-KEEPOUT-003 — keepout with nothing to centre on
// -----------------------------------------------------------------------------

/// A keepout is a radius around a place. When no component matches its
/// explicit `anchor` — or, without an anchor, its own name — the exporter
/// has no geometry to write: the old exporter silently placed it at the
/// board centre, which is a corridor over whatever happens to sit in the
/// middle of the board. The warning replaces that silence.
struct KeepoutWithoutAnchorRule;

impl ErcRule for KeepoutWithoutAnchorRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-KEEPOUT-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for ko in &board.keepouts {
            // An explicit coordinate is geometry of its own; the exporter
            // places it, so there is nothing missing to warn about.
            if ko.at.is_some() {
                continue;
            }
            let anchor = ko.anchor.as_deref().unwrap_or(ko.name.as_str());
            let anchored = board.components.iter().any(|component| {
                component.refdes.eq_ignore_ascii_case(anchor)
                    || component.kind.eq_ignore_ascii_case(anchor)
            });
            if anchored {
                continue;
            }
            let expected = match ko.anchor.as_deref() {
                Some(anchor) => format!(
                    "`keepout {}` to name an existing component with `anchor \"{anchor}\"`",
                    ko.name
                ),
                None => format!(
                    "`keepout {}` to match a component's refdes or kind, or to carry \
                     `anchor \"REFDES\"`",
                    ko.name
                ),
            };
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "keepout has no component to centre on",
                )
                .location(Location::from_span(file.to_string(), ko.source_span))
                .expected(expected)
                .found(format!(
                    "no declared component matches `{anchor}`, so the keepout is not exported"
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-001 — duplicate refdes across components
// -----------------------------------------------------------------------------

struct DuplicateRefdesRule;

impl ErcRule for DuplicateRefdesRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use std::collections::HashMap;
        let mut seen: HashMap<&str, &str> = HashMap::new();
        let mut out = Vec::new();
        for component in &board.components {
            if seen
                .insert(component.refdes.as_str(), component.refdes.as_str())
                .is_some()
            {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "duplicate component reference designator",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected("each refdes to appear at most once")
                    .found(format!(
                        "{} was already used by another component",
                        component.describe()
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-004 — refdes letter does not match the component kind
// -----------------------------------------------------------------------------

/// IEEE / industry reference-designator letters. Only
/// kinds with a well-known letter are listed; unknown kinds are
/// never flagged (no false positives on new taxonomies).
fn accepted_refdes_prefixes(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "resistor" => &["R"][..],
        "capacitor" => &["C"][..],
        "inductor" => &["L"][..],
        "filter" => &["L", "FL", "F"][..],
        "diode" | "led" => &["D"][..],
        "transistor" => &["Q"][..],
        "crystal" => &["Y", "X"][..],
        "switch" => &["SW", "S"][..],
        "relay" => &["K"][..],
        "fuse" => &["F"][..],
        "battery" => &["BT"][..],
        "antenna" => &["E", "AN"][..],
        "buzzer" => &["LS", "BZ"][..],
        "connector" => &["J", "P", "CON"][..],
        // IC-family kinds: any package-level "U" convention.
        "ic" | "mcu" | "fpga" | "sensor" | "regulator" | "opamp" | "memory" | "modem"
        | "charger" | "secure_element" | "display" | "level_shifter" => &["U"][..],
        // Mechanical / test parts (Phase D2).
        "mounting_hole" => &["H", "MH"][..],
        "testpoint" => &["TP"][..],
        "fiducial" => &["FID"][..],
        _ => return None,
    })
}

/// Kinds that carry no electrical connectivity by design (Phase D2):
/// mechanical and test parts. They are exempt from the connectivity
/// rules that assume a part must be wired (orphan, no-driver, …).
fn is_non_electrical_kind(kind: &str) -> bool {
    matches!(kind, "mounting_hole" | "fiducial")
}

struct RefdesPrefixRule;

impl ErcRule for RefdesPrefixRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-004"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(accepted) = accepted_refdes_prefixes(&component.kind) else {
                continue;
            };
            // Leading letter run of the refdes (e.g. "SW3" -> "SW").
            let prefix = letter_run(&component.refdes);
            if accepted.contains(&prefix) {
                continue;
            }
            // A module instance prefixes every refdes with its label
            // (`CH1_U1`) and puts its parts on a sheet named after it, so on
            // a sheet the run after the last `_` is judged too. Only as a
            // second chance: a part in a user `sheet {}` block is on a sheet
            // as well, and `J_SOIL1` there is a connector named `J`, not
            // `SOIL`. The board does not record which sheets are module
            // instances, and a `use` may set its own prefix, so the whole
            // refdes cannot be told apart from an instance prefix by shape.
            let local_accepted = component.sheet.is_some()
                && component
                    .refdes
                    .rsplit_once('_')
                    .is_some_and(|(_, local)| accepted.contains(&letter_run(local)));
            if local_accepted {
                continue;
            }
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    format!(
                        "refdes prefix `{}` is unconventional for a {}",
                        prefix, component.kind
                    ),
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "a {}-prefixed refdes ({}), per the IEEE reference-designator                      convention reviewers expect",
                    accepted[0],
                    accepted
                        .iter()
                        .map(|p| format!("`{p}n`"))
                        .collect::<Vec<_>>()
                        .join(", "),
                ))
                .found(format!(
                    "{} declared as kind `{}`",
                    component.describe(),
                    component.kind
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

/// The leading run of ASCII letters in a refdes (`"SW3"` gives `"SW"`).
fn letter_run(refdes: &str) -> &str {
    let end = refdes
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(refdes.len());
    &refdes[..end]
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-002 — empty refdes
// -----------------------------------------------------------------------------

struct EmptyRefdesRule;

impl ErcRule for EmptyRefdesRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            if component.refdes.is_empty() {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "component refdes is empty",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected("a non-empty refdes such as `U1`, `R3`, `J5`")
                    .found("empty refdes")
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NAME-003 — refdes does not start with an ASCII letter
// -----------------------------------------------------------------------------

struct RefdesFormatRule;

impl ErcRule for RefdesFormatRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NAME-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Naming
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let first = component.refdes.chars().next();
            if first.is_some_and(|c| !c.is_ascii_alphabetic()) {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "refdes does not begin with a letter",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected("refdes to begin with an ASCII letter (`U1`, `R3`, ...)")
                    .found(format!("{} starts with a non-letter", component.describe()))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PROCESS-002 — the declared process does not offer a required one
// -----------------------------------------------------------------------------

/// A board declaring `requires <process>` against a manufacturer whose tier
/// does not offer it.
///
/// The gate between the design's half of the decision and the fab's. Without
/// it, `requires via_in_pad` would be a comment: the board would export, the
/// router would route, and the panel would come back bridged because nothing
/// ever compared the requirement with the process.
///
/// Reported here rather than at the router, so a board that cannot be built
/// fails `synth check` without waiting for copper. The router's own refusal
/// quotes the escape arithmetic, which needs geometry this stage does not
/// have.
struct RequiredProcessOfferedRule {
    /// `--krt-allow-via-in-pad`. An operator who has taken responsibility for
    /// via-in-pad on an incapable tier silences this rule for that
    /// requirement, and only that one.
    via_in_pad_override: bool,
}

impl ErcRule for RequiredProcessOfferedRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PROCESS-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        if board.required_processes.is_empty() {
            return Vec::new();
        }

        // An undeclared manufacturer resolves the same way the router and the
        // DRC resolve it, so a board cannot reach a capability by leaving the
        // tier unstated.
        // On its layer count: what a fabricator fills by default depends on it.
        let profile = synth_drc::ManufacturerProfile::for_board(board);

        board
            .required_processes
            .iter()
            .filter(|requirement| match requirement {
                synth_ir::ProcessRequirement::ViaInPad => {
                    !profile.via_in_pad && !self.via_in_pad_override
                }
                synth_ir::ProcessRequirement::DoubleSidedAssembly => !profile.double_sided_assembly,
            })
            .map(|requirement| {
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "the declared manufacturer does not offer a required fabrication process",
                )
                .location(Location::from_span(file.to_string(), board.source_span))
                .expected(format!(
                    "a manufacturer profile that offers `{}`",
                    requirement.as_source()
                ))
                .found(format!(
                    "`requires {}` against profile `{}`, which does not offer it; \
                     declare `manufacturer \"{}\"` to use it",
                    requirement.as_source(),
                    profile.name,
                    match requirement {
                        synth_ir::ProcessRequirement::ViaInPad => {
                            synth_drc::ManufacturerProfile::OFFERING_VIA_IN_PAD
                        }
                        synth_ir::ProcessRequirement::DoubleSidedAssembly => {
                            synth_drc::ManufacturerProfile::OFFERING_DOUBLE_SIDED_ASSEMBLY
                        }
                    }
                    .join("\"` or `manufacturer \"")
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build()
            })
            .collect()
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-NETCLASS-002 — an impedance width too narrow for the declared current
// -----------------------------------------------------------------------------

/// A class that declares an `impedance` target and a `current`, but no
/// `trace_width`, has its width set by both. Over the declared stackup the
/// target fixes one width; the current needs at least another (IPC-2221, at
/// the profile's temperature rise on the thinnest copper). When the current
/// needs more, no single width meets both: the exporter routes the class at
/// the current's width, which misses the impedance target. Report it here
/// instead of choosing for the author.
struct NetClassImpedanceCurrentRule;

impl ErcRule for NetClassImpedanceCurrentRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-NETCLASS-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        board
            .netclasses
            .iter()
            .filter(|class| class.trace_width.is_none())
            .filter_map(|class| {
                let impedance_nm = synth_drc::class_impedance_width_nm(board, class)?;
                let current_nm = synth_drc::class_ampacity_width_nm(board, class)?;
                (current_nm > impedance_nm).then(|| {
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        format!(
                            "netclass `{}`: its impedance width is too narrow for its declared current",
                            class.name
                        ),
                    )
                    .location(Location::from_span(file.to_string(), board.source_span))
                    .expected(format!(
                        "a width that meets both the {:.0} ohm target and the {:.2} A current",
                        class.impedance.map_or(0.0, synth_ir::Impedance::to_ohms),
                        class.current.map_or(0.0, synth_ir::Current::to_amps),
                    ))
                    .found(format!(
                        "the {:.0} ohm target needs {:.3} mm over the declared stackup; \
                         {:.2} A needs at least {:.3} mm. Put the current-carrying nets in \
                         their own class, lower the declared current, or change the stackup \
                         (a thicker outer dielectric widens the {:.0} ohm trace)",
                        class.impedance.map_or(0.0, synth_ir::Impedance::to_ohms),
                        synth_geometry::nm_to_mm(impedance_nm),
                        class.current.map_or(0.0, synth_ir::Current::to_amps),
                        synth_geometry::nm_to_mm(current_nm),
                        class.impedance.map_or(0.0, synth_ir::Impedance::to_ohms),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build()
                })
            })
            .collect()
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PROCESS-006 — the declared process is not offered for this stackup
// -----------------------------------------------------------------------------

/// A surcharged tier is quoted against a stackup, not sold outright.
///
/// JLCPCB offers the 0.2 mm drill on its 4- and 6-layer builds; a 2-layer
/// board cannot buy it. Profile resolution matches on the manufacturer string
/// alone, so without this a 2-layer board could declare `jlc-advanced`, clear
/// the 0.2 mm drill and via-in-pad checks against a floor no fabricator had
/// agreed to, and be reported fabrication-ready. The capability descriptor
/// advertised the restriction and nothing enforced it, which is the gap this
/// closes.
///
/// A profile that names no layer counts is offered on every stackup, which is
/// every stock tier: their floors are the fabricator's baseline and do not
/// depend on how many layers are stacked.
struct ProcessLayerApplicabilityRule;

impl ErcRule for ProcessLayerApplicabilityRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PROCESS-006"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let Some(declared) = board.manufacturer.as_deref() else {
            return Vec::new();
        };
        // A manufacturer the source defines is not a built-in process.
        if board.manufacturer_def().is_some() {
            return Vec::new();
        }
        let profile = synth_drc::ManufacturerProfile::from_name(declared);
        if profile.supports_layers(board.layers) {
            return Vec::new();
        }
        let offered = profile
            .supported_layers
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        vec![
            DiagnosticBuilder::new(
                self.code(),
                Severity::Error,
                "the declared manufacturer process is not offered for this layer count",
            )
            .location(Location::from_span(file.to_string(), board.source_span))
            .expected(format!(
                "`manufacturer \"{}\"` on a board of {offered} layers",
                profile.name
            ))
            .found(format!(
                "`manufacturer \"{}\"` on a {}-layer board",
                profile.name, board.layers
            ))
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
            .build(),
        ]
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-PROCESS-001 — the declared manufacturer is not a profile name
// -----------------------------------------------------------------------------

/// A `manufacturer` that no profile claims is judged against `jlc-standard`.
///
/// That is the safe floor, and it is also a silent one: a board that wrote
/// `jlcpcb_advanced` for `jlc-advanced` is held to the standard floor with no
/// via-in-pad, so a ball-grid part's fanout is refused later, in the router,
/// with no pointer back to the misspelt name. Saying so at the declaration
/// costs nothing.
struct ManufacturerNameRecognisedRule;

impl ErcRule for ManufacturerNameRecognisedRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-PROCESS-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let Some(declared) = board.manufacturer.as_deref() else {
            return Vec::new();
        };
        if synth_drc::ManufacturerProfile::recognises_name(declared)
            || board.manufacturer_def().is_some()
        {
            return Vec::new();
        }
        vec![
            DiagnosticBuilder::new(
                self.code(),
                Severity::Warning,
                "the declared manufacturer is not a known profile; `jlc-standard` floors apply",
            )
            .location(Location::from_span(file.to_string(), board.source_span))
            .expected(
                "`jlc-standard`, `jlc-filled-via`, `jlc-advanced`, `pcbway` or `oshpark`, or a manufacturer the design defines",
            )
            .found(format!("`manufacturer \"{declared}\"`"))
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
            .build(),
        ]
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PROCESS-007 — a manufacturer definition takes a built-in name
// -----------------------------------------------------------------------------

/// A `manufacturer "…" { … }` definition whose name a built-in profile
/// already answers to. Either reading would be silent: the definition would
/// replace limits a fabricator publishes, or the built-in would ignore limits
/// the author wrote. So it is refused.
struct ManufacturerDefinitionShadowsRule;

impl ErcRule for ManufacturerDefinitionShadowsRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PROCESS-007"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        board
            .manufacturer_defs
            .iter()
            .filter(|def| synth_drc::ManufacturerProfile::recognises_name(&def.name))
            .map(|def| {
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "a manufacturer definition has the name of a built-in profile",
                )
                .location(Location::from_span(file.to_string(), def.source_span))
                .expected("a name no built-in profile answers to")
                .found(format!(
                    "`manufacturer \"{}\" {{ … }}`, which is the built-in `{}`",
                    def.name,
                    synth_drc::ManufacturerProfile::from_name(&def.name).name
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build()
            })
            .collect()
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-PROCESS-002 — the design's limits give way to the manufacturer it names
// -----------------------------------------------------------------------------

/// A board that names a manufacturer and also states `limits { … }`. The
/// manufacturer's limits hold; the board's own are not used. Each one that is
/// looser than the manufacturer's is named, since the author may have laid
/// the board out to a size the manufacturer does not make.
struct LimitsUnderManufacturerRule;

impl ErcRule for LimitsUnderManufacturerRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-PROCESS-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let Some(declared) = board.manufacturer.as_deref() else {
            return Vec::new();
        };
        if board.limits.is_empty() {
            return Vec::new();
        }
        let held = synth_drc::ManufacturerProfile::for_board(board).stated_limits_nm();
        let looser: Vec<String> = board
            .limits
            .entries()
            .iter()
            .zip(held)
            .filter_map(|((name, stated), (_, held_nm))| {
                let stated = (*stated)?;
                (stated.0 < held_nm).then(|| {
                    format!(
                        "{name} {:.3} mm (manufacturer {:.3} mm)",
                        stated.to_mm(),
                        synth_ir::Length(held_nm).to_mm()
                    )
                })
            })
            .collect();
        let found = if looser.is_empty() {
            "none of the stated limits is looser than the manufacturer's".to_string()
        } else {
            format!("looser than the manufacturer's: {}", looser.join(", "))
        };
        vec![
            DiagnosticBuilder::new(
                self.code(),
                Severity::Warning,
                "the board states limits and names a manufacturer; the manufacturer's limits apply",
            )
            .location(Location::from_span(file.to_string(), board.source_span))
            .expected(format!(
                "either `manufacturer \"{declared}\"` or a `limits` block, not both"
            ))
            .found(found)
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
            .build(),
        ]
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PROCESS-003 — declared via geometry is below the process floor
// -----------------------------------------------------------------------------

/// A `netclass` whose declared via cannot be drilled by the declared process.
///
/// Making via geometry declarable without this check would be worse than
/// leaving it hardcoded: a board could ask for a 0.15 mm drill on a tier whose
/// floor is 0.3 mm, the exporter would write it into the net class, the router
/// would honour it, and the first sign of trouble would be the fab's quote or
/// the panel.
///
/// Judged on the geometry the board is *exported* with, so declaring one half
/// is checked against the default for the other. A class declaring neither
/// makes no claim and is not judged.
struct DeclaredViaGeometryRule;

impl ErcRule for DeclaredViaGeometryRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PROCESS-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        // The limits the board is held to, resolved as the exporter and the
        // router resolve them: a class is judged against the floor it will
        // be built to.
        let profile = synth_drc::ManufacturerProfile::for_board(board);
        let mut out = Vec::new();

        for class in board
            .netclasses
            .iter()
            .filter(|c| c.declares_via_geometry())
        {
            let diameter = class.effective_via_diameter();
            let drill = class.effective_via_drill();

            // A diameter that does not clear its own drill is a hole, not a
            // via. Reported alone, because the ring figure below would be
            // negative and read as a merely thin ring.
            if diameter.0 <= drill.0 {
                out.push(via_finding(
                    self.code(),
                    file,
                    class,
                    "a via diameter larger than its drill",
                    format!(
                        "`{}` declares {} diameter over a {} drill, leaving no copper",
                        class.name,
                        via_mm(diameter),
                        via_mm(drill)
                    ),
                ));
                continue;
            }

            if drill.0 < profile.min_drill_diameter_nm {
                out.push(via_finding(
                    self.code(),
                    file,
                    class,
                    format!(
                        "a drill of at least {} on profile `{}`",
                        via_mm(synth_ir::Length(profile.min_drill_diameter_nm)),
                        profile.name
                    ),
                    format!("`{}` declares a {} drill", class.name, via_mm(drill)),
                ));
            }

            let ring = class.annular_ring_nm();
            if ring < profile.min_annular_ring_nm {
                out.push(via_finding(
                    self.code(),
                    file,
                    class,
                    format!(
                        "an annular ring of at least {} on profile `{}`",
                        via_mm(synth_ir::Length(profile.min_annular_ring_nm)),
                        profile.name
                    ),
                    format!(
                        "`{}` declares {} diameter over a {} drill, a {} ring",
                        class.name,
                        via_mm(diameter),
                        via_mm(drill),
                        via_mm(synth_ir::Length(ring))
                    ),
                ));
            }

            // A smallest via the limits state on top of the hole and its
            // ring. One a `minimum` block sets is E-SYNTH-BOARD-014's.
            let smallest = profile.min_via_diameter_nm();
            let by_minimum = board.minimum.via_diameter.is_some_and(|m| diameter.0 < m.0);
            if diameter.0 < smallest
                && ring >= profile.min_annular_ring_nm
                && drill.0 >= profile.min_drill_diameter_nm
                && !by_minimum
            {
                out.push(via_finding(
                    self.code(),
                    file,
                    class,
                    format!(
                        "a via diameter of at least {} on profile `{}`",
                        via_mm(synth_ir::Length(smallest)),
                        profile.name
                    ),
                    format!("`{}` declares a {} via", class.name, via_mm(diameter)),
                ));
            }
        }

        out
    }
}

fn via_mm(length: synth_ir::Length) -> String {
    format!("{:.3} mm", length.to_mm())
}

fn via_finding(
    code: &str,
    file: &str,
    class: &synth_ir::NetClass,
    expected: impl Into<String>,
    found: impl Into<String>,
) -> Diagnostic {
    DiagnosticBuilder::new(
        code,
        Severity::Error,
        "declared via geometry is below the process floor",
    )
    .location(Location::from_span(file.to_string(), class.source_span))
    .expected(expected.into())
    .found(found.into())
    .explanation_url(format!("synth.docs/diagnostics/{code}"))
    .build()
}

// -----------------------------------------------------------------------------
// E-SYNTH-BOARD-001 — board declared with zero layers
// -----------------------------------------------------------------------------

struct BoardZeroLayersRule;

impl ErcRule for BoardZeroLayersRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-BOARD-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if board.layers == 0 {
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "board declared with zero layers",
                )
                .location(Location::from_span(file.to_string(), board.source_span))
                .expected("at least one copper layer")
                .found("layers = 0")
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-BOARD-002 — board has no components
// -----------------------------------------------------------------------------

struct EmptyBoardRule;

impl ErcRule for EmptyBoardRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-BOARD-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if board.components.is_empty() {
            out.push(
                DiagnosticBuilder::new(self.code(), Severity::Warning, "board has no components")
                    .location(Location::from_span(file.to_string(), board.source_span))
                    .expected("at least one component declared on the board")
                    .found("zero components")
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
            );
        }
        out
    }
}

fn cap_name(cap: PinCapability) -> &'static str {
    match cap {
        PinCapability::Gpio => "gpio",
        PinCapability::UsbDp => "usb_dp",
        PinCapability::UsbDn => "usb_dn",
        PinCapability::UsbVbus => "usb_vbus",
        PinCapability::SpiMosi => "spi_mosi",
        PinCapability::SpiMiso => "spi_miso",
        PinCapability::SpiSck => "spi_sck",
        PinCapability::SpiCs => "spi_cs",
        PinCapability::I2cSda => "i2c_sda",
        PinCapability::I2cScl => "i2c_scl",
        PinCapability::UartTx => "uart_tx",
        PinCapability::UartRx => "uart_rx",
        PinCapability::Swdio => "swdio",
        PinCapability::Swclk => "swclk",
        PinCapability::IspMosi => "isp_mosi",
        PinCapability::IspMiso => "isp_miso",
        PinCapability::IspSck => "isp_sck",
        PinCapability::IspReset => "isp_reset",
        PinCapability::BootUartTx => "boot_uart_tx",
        PinCapability::BootUartRx => "boot_uart_rx",
        PinCapability::BootUsbDp => "boot_usb_dp",
        PinCapability::BootUsbDn => "boot_usb_dn",
        PinCapability::AnalogInput => "analog_input",
        PinCapability::AnalogOutput => "analog_output",
        PinCapability::ClockInput => "clock_input",
        PinCapability::ClockOutput => "clock_output",
        PinCapability::Reset => "reset",
        PinCapability::BootMode => "boot_mode",
        PinCapability::BootStrapLow => "boot_strap_low",
        PinCapability::BootStrapHigh => "boot_strap_high",
        PinCapability::BootStrapLowOrFloating => "boot_strap_low_or_floating",
        PinCapability::UsbCc => "usb_cc",
        PinCapability::RfFeed => "rf_feed",
        _ => "?",
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-USB-002 — USB-C CC pin missing pull-down resistor
// -----------------------------------------------------------------------------

struct UsbCcPullDownRule;

impl ErcRule for UsbCcPullDownRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-USB-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = floating_cc_pins(board, file, self.code());
        for net in &board.nets {
            let has_cc = net.endpoints.iter().any(|e| {
                endpoint_has_any_capability(board, e.component, e.pin, &[PinCapability::UsbCc])
            });
            if !has_cc {
                continue;
            }
            let has_resistor = net.endpoints.iter().any(|e| {
                board
                    .component(e.component)
                    .and_then(|c| c.part.as_ref())
                    .is_some_and(|p| p.kind == "resistor")
            });
            if !has_resistor {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "USB-C CC pin missing pull-down resistor",
                    )
                    .location(Location::from_span(
                        file.to_string(),
                        net.endpoints[0].source_span,
                    ))
                    .expected("a pull-down resistor or CC controller connected to the CC net")
                    .found(format!(
                        "net `{}` carrying CC pin has no resistor endpoint",
                        net.name
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

/// A CC pin on no net at all.
///
/// The net loop above only sees CC pins some `connect` already mentions, so
/// a receptacle whose CC1 and CC2 were never wired had nothing to inspect
/// (absmach/synth#82). That is the worse case: with no Rd a compliant source
/// never detects the sink and never turns VBUS on, so the board cannot be
/// powered. An error, where the connected-but-no-resistor case stays a
/// warning because a CC controller may be on the net.
fn floating_cc_pins(board: &Board, file: &str, code: &'static str) -> Vec<Diagnostic> {
    let wired: std::collections::BTreeSet<(ComponentId, PinId)> = board
        .nets
        .iter()
        .flat_map(|net| net.endpoints.iter().map(|e| (e.component, e.pin)))
        .collect();
    let mut out = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        let floating: Vec<&str> = part
            .pins
            .iter()
            .enumerate()
            .filter(|(_, pin)| pin.capabilities.contains(&PinCapability::UsbCc))
            .filter(|(index, _)| {
                let index = u32::try_from(*index).unwrap_or(u32::MAX);
                !wired.contains(&(component.id, PinId(index)))
            })
            .map(|(_, pin)| pin.name.as_str())
            .collect();
        if floating.is_empty() {
            continue;
        }
        out.push(
            DiagnosticBuilder::new(code, Severity::Error, "USB-C CC pin left floating")
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(
                    "each CC pin pulled down through 5.1 kOhm to ground (Rd) for a sink, or \
                     wired to a CC controller",
                )
                .found(format!(
                    "{} on `{}` connected to nothing; a compliant source never detects the \
                     sink and never turns VBUS on",
                    floating
                        .iter()
                        .map(|pin| component.describe_pin(pin))
                        .collect::<Vec<_>>()
                        .join(" and "),
                    part.id,
                ))
                .explanation_url(format!("synth.docs/diagnostics/{code}"))
                .build(),
        );
    }
    out
}

// -----------------------------------------------------------------------------
// E-SYNTH-USB-003 — too much capacitance on USB power at plug-in
// -----------------------------------------------------------------------------

/// The most capacitance a USB 2.0 device may connect to VBUS at plug-in,
/// 10 µF, plus 10 % so that a 100 nF bypass beside a 10 µF capacitor passes.
const USB_VBUS_MAX_F: f64 = 11.0e-6;

/// Adds up the capacitors from a USB connector's VBUS to ground. They all
/// charge at once when the cable goes in, and the surge can pull the host's
/// supply down. Fuses, ferrite beads and inductors do not limit that surge, so
/// the net behind one counts too; a load switch or regulator ends the search.
struct UsbVbusCapacitanceRule;

impl ErcRule for UsbVbusCapacitanceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-USB-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let mut reported = std::collections::BTreeSet::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref().filter(|p| p.kind == "connector") else {
                continue;
            };
            let vbus: Vec<NetId> = part
                .pins
                .iter()
                .enumerate()
                .filter(|(_, pin)| pin.capabilities.contains(&PinCapability::UsbVbus))
                .filter_map(|(index, _)| {
                    let pin = PinId(u32::try_from(index).ok()?);
                    board.nets_containing(component.id, pin).next()
                })
                .map(|(id, _)| id)
                .collect();
            let nets = nets_fed_at_plug_in(board, vbus);
            let on_vbus = |id: &NetId| board.net(*id);
            // A board that drives VBUS is the host side, which needs bulk. The
            // connector's own VBUS pin may be typed as an output too.
            let board_drives_vbus = nets.iter().filter_map(on_vbus).any(|net| {
                net.endpoints.iter().any(|e| {
                    board.pin(e.component, e.pin).is_some_and(|p| {
                        p.electrical_type == ElectricalType::PowerOutput
                            && !p.capabilities.contains(&PinCapability::UsbVbus)
                    })
                })
            });
            if board_drives_vbus {
                continue;
            }
            let mut caps = std::collections::BTreeMap::new();
            for net in nets.iter().filter_map(on_vbus) {
                for e in &net.endpoints {
                    if let Some((cap, farads)) = capacitor_to_ground(board, e.component, e.pin) {
                        caps.insert(cap.id, (cap.refdes.as_str(), farads));
                    }
                }
            }
            let total_f: f64 = caps.values().map(|(_, farads)| farads).sum();
            // The tiny allowance absorbs rounding in the sum.
            if total_f <= USB_VBUS_MAX_F * (1.0 + 1e-9) || !reported.insert(nets) {
                continue;
            }
            let names: Vec<&str> = caps.values().map(|(refdes, _)| *refdes).collect();
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "too much capacitance on USB power at plug-in",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(
                    "at most 10 µF from VBUS to ground, or a load switch with a controlled \
                     rise time in front of the rest",
                )
                .found(format!(
                    "{:.1} µF charges from {} at plug-in: {}",
                    total_f * 1e6,
                    component.refdes,
                    names.join(", "),
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

/// `start` and every net joined to it through a fuse, ferrite bead or inductor.
fn nets_fed_at_plug_in(board: &Board, start: Vec<NetId>) -> std::collections::BTreeSet<NetId> {
    let mut seen = std::collections::BTreeSet::new();
    let mut queue = start;
    while let Some(id) = queue.pop() {
        let Some(net) = board.net(id) else {
            continue;
        };
        if is_ground_net(board, net) || !seen.insert(id) {
            continue;
        }
        for e in &net.endpoints {
            let passes_surge = board.component(e.component).is_some_and(|c| {
                !c.dnp
                    && c.part.as_ref().is_some_and(|p| {
                        p.pins.len() == 2 && matches!(p.kind.as_str(), "fuse" | "inductor")
                    })
            });
            if passes_surge {
                let far = PinId(u32::from(e.pin.0 == 0));
                queue.extend(board.nets_containing(e.component, far).map(|(id, _)| id));
            }
        }
    }
    seen
}

/// The fitted capacitor `id` and its value in farads, when the terminal other
/// than `pin` is on ground. `None` for an unreadable value.
fn capacitor_to_ground(board: &Board, id: ComponentId, pin: PinId) -> Option<(&Component, f64)> {
    let cap = board.component(id)?;
    let part = cap.part.as_ref()?;
    if cap.dnp || part.kind != "capacitor" || part.pins.len() != 2 {
        return None;
    }
    let far = PinId(u32::from(pin.0 == 0));
    let (_, net) = board.nets_containing(id, far).next()?;
    if !is_ground_net(board, net) {
        return None;
    }
    Some((cap, parse_capacitance(cap.value.as_deref()?)?))
}

// -----------------------------------------------------------------------------
// E-SYNTH-SPI-002 — SPI MOSI/MISO pin direction mismatch
// -----------------------------------------------------------------------------

struct SpiDirectionRule;

impl ErcRule for SpiDirectionRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-SPI-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let has_spi = net.endpoints.iter().any(|e| {
                endpoint_has_any_capability(
                    board,
                    e.component,
                    e.pin,
                    &[PinCapability::SpiMosi, PinCapability::SpiMiso],
                )
            });
            if !has_spi {
                continue;
            }
            let outputs: Vec<_> = net
                .endpoints
                .iter()
                .filter(|e| {
                    board
                        .pin(e.component, e.pin)
                        .is_some_and(|p| matches!(p.electrical_type, ElectricalType::Output))
                })
                .collect();
            if outputs.len() >= 2 {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "SPI direction collision (multiple outputs)",
                    )
                    .location(Location::from_span(
                        file.to_string(),
                        outputs[1].source_span,
                    ))
                    .expected("at most one output driver on SPI line")
                    .found(format!("multiple output drivers on SPI net `{}`", net.name))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-DIFF-003 — differential pair leg not fully connected
// -----------------------------------------------------------------------------

struct DiffPairBothLegsConnectedRule;

impl ErcRule for DiffPairBothLegsConnectedRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-DIFF-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for dp in &board.diff_pairs {
            let [(_, pos), (_, neg)] = board.diff_pair_legs(dp);
            let pos_len = pos.map_or(0, |n| n.endpoints.len());
            let neg_len = neg.map_or(0, |n| n.endpoints.len());

            if pos_len < 2 || neg_len < 2 {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "differential pair leg not fully connected",
                    )
                    .location(Location::from_span(file.to_string(), dp.source_span))
                    .expected(format!(
                        "both positive ({}) and negative ({}) legs to be connected to at least 2 endpoints",
                        dp.positive, dp.negative
                    ))
                    .found(format!(
                        "leg endpoints: {} has {}, {} has {}",
                        dp.positive, pos_len, dp.negative, neg_len
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.8,
                        rationale: Some("delete unconnected diff_pair declaration".into()),
                        patch_consequence_preview: None,
                        kind: synth_diagnostics::PatchKind::DeleteRange {
                            range: dp.source_span,
                        },
                    })
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-DIFF-004 — a net is a leg of more than one differential pair
// -----------------------------------------------------------------------------

struct DiffPairNetReuseRule;

impl ErcRule for DiffPairNetReuseRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-DIFF-004"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Connectivity
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        // (net, index of the pair that first used it, that leg's name)
        let mut claimed: Vec<(NetId, usize, &str)> = Vec::new();
        for (idx, dp) in board.diff_pairs.iter().enumerate() {
            let mut reused = Vec::new();
            for (leg, net) in board.diff_pair_legs(dp) {
                let Some(net) = net else { continue };
                // A pair may name one net twice (an impedance target on a
                // single-ended RF net, see RF-003); only reuse across pairs
                // is an error.
                match claimed.iter().find(|(id, ..)| *id == net.id) {
                    Some(&(_, owner_idx, owner)) if owner_idx != idx => reused.push(format!(
                        "`{leg}` resolves to net `{}`, already a leg (`{owner}`) of another pair",
                        net.name
                    )),
                    Some(_) => {}
                    None => claimed.push((net.id, idx, leg)),
                }
            }
            if !reused.is_empty() {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "net is a leg of more than one differential pair",
                    )
                    .location(Location::from_span(file.to_string(), dp.source_span))
                    .expected("each net to belong to at most one differential pair")
                    .found(reused.join("; "))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-DIFF-005 — differential-pair leg resolves to a power or ground net
// -----------------------------------------------------------------------------

struct DiffPairOnPowerNetRule;

impl ErcRule for DiffPairOnPowerNetRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-DIFF-005"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Protocol
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for dp in &board.diff_pairs {
            // One diagnostic per leg, unlike DIFF-004: each leg is a different
            // net with its own power pin to name.
            for (leg, net) in board.diff_pair_legs(dp) {
                let Some(net) = net else { continue };
                let power_pin = net.endpoints.iter().find_map(|e| {
                    let pin = board.pin(e.component, e.pin)?;
                    if !matches!(
                        pin.electrical_type,
                        ElectricalType::PowerInput
                            | ElectricalType::PowerOutput
                            | ElectricalType::GroundReference
                    ) {
                        return None;
                    }
                    let refdes = board.component(e.component).map_or("?", |c| &c.refdes);
                    Some(format!("{refdes}.{}", pin.name))
                });
                if let Some(power_pin) = power_pin {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Error,
                            "differential-pair leg is on a power or ground net",
                        )
                        .location(Location::from_span(file.to_string(), dp.source_span))
                        .expected("both legs to be signal nets")
                        .found(format!(
                            "`{leg}` resolves to net `{}`, which carries power pin `{power_pin}`",
                            net.name
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-011 — regulator feedback pin is fed from the switching node
// -----------------------------------------------------------------------------

struct RegulatorFeedbackOnSwitchNodeRule;

fn net_endpoint_with<'a>(
    board: &Board,
    net: &'a synth_ir::Net,
    cap: PinCapability,
) -> Option<&'a synth_ir::NetEndpoint> {
    net.endpoints
        .iter()
        .find(|e| endpoint_has_any_capability(board, e.component, e.pin, &[cap]))
}

fn describe_endpoint(board: &Board, e: &synth_ir::NetEndpoint) -> String {
    match (board.component(e.component), board.pin(e.component, e.pin)) {
        (Some(c), Some(p)) => c.describe_pin(&p.name),
        _ => "?".to_string(),
    }
}

fn switch_node_via_resistor<'a>(
    board: &'a Board,
    net: &synth_ir::Net,
) -> Option<(&'a synth_ir::NetEndpoint, &'a str)> {
    net.endpoints
        .iter()
        .filter(|e| is_two_pin_resistor(board, e.component))
        .find_map(|r| {
            let resistor = board.component(r.component)?;
            let far_net = board.net(deep_erc::other_pin_net(board, resistor, r.pin)?)?;
            let sw = net_endpoint_with(board, far_net, PinCapability::SwitchNode)?;
            Some((sw, resistor.refdes.as_str()))
        })
}

impl ErcRule for RegulatorFeedbackOnSwitchNodeRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-011"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for net in &board.nets {
            for fb in net.endpoints.iter().filter(|e| {
                endpoint_has_any_capability(board, e.component, e.pin, &[PinCapability::Feedback])
            }) {
                let (sw, how) =
                    if let Some(sw) = net_endpoint_with(board, net, PinCapability::SwitchNode) {
                        (sw, format!("shares net `{}` with", net.name))
                    } else if let Some((sw, refdes)) = switch_node_via_resistor(board, net) {
                        (sw, format!("is joined through resistor `{refdes}` to"))
                    } else {
                        continue;
                    };
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "regulator feedback is taken from the switching node",
                    )
                    .location(Location::from_span(file.to_string(), fb.source_span))
                    .expected(
                        "the feedback pin to sense the regulated output, not the switching node",
                    )
                    .found(format!(
                        "feedback pin {} {how} switch-node pin {}",
                        describe_endpoint(board, fb),
                        describe_endpoint(board, sw),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-RF-003 — RF feed net missing impedance constraint
// -----------------------------------------------------------------------------

struct RfFeedImpedanceRule;

impl ErcRule for RfFeedImpedanceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-RF-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Rf
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let rf_pins: Vec<_> = part
                .pins
                .iter()
                .enumerate()
                .filter(|(_, p)| p.capabilities.contains(&PinCapability::RfFeed))
                .collect();

            for (idx, pin) in rf_pins {
                let pid = PinId(idx as u32);
                let Some((_, net)) = board.nets_containing(component.id, pid).next() else {
                    continue;
                };
                // A single-ended feed is controlled by its netclass's
                // `impedance` target; a pair by its `diff_pair`'s. Accepting
                // only the second pushed single-ended feeds into a
                // `diff_pair` naming two pins of the same net.
                let class_target = net.netclass.as_deref().is_some_and(|name| {
                    board
                        .netclasses
                        .iter()
                        .any(|class| class.name == name && class.impedance.is_some())
                });
                let has_impedance = class_target
                    || board.diff_pairs.iter().any(|dp| {
                        (board.net_matches_name(net, &dp.positive)
                            || board.net_matches_name(net, &dp.negative))
                            && dp.impedance.is_some()
                    });
                if !has_impedance {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Warning,
                            "RF feed net missing impedance constraint",
                        )
                        .location(Location::from_span(file.to_string(), component.source_span))
                        .expected(format!(
                            "controlled impedance constraint for RF feed pin {} on net `{}`",
                            component.describe_pin(&pin.name),
                            net.name
                        ))
                        .found("no impedance constraint specified for this net".to_string())
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .smt_constraint("(assert (= impedance 50))")
                        .suggested_fix(synth_diagnostics::Patch {
                            confidence: 0.95,
                            rationale: Some(
                                "SMT quantitative 50ohm RF impedance constraint".into(),
                            ),
                            patch_consequence_preview: None,
                            kind: synth_diagnostics::PatchKind::SolveSmt {
                                constraint: "(assert (= impedance 50))".into(),
                                target_range: Some(synth_diagnostics::Span::new(
                                    component.source_span.byte_end,
                                    component.source_span.byte_end,
                                )),
                                replacement_template: Some(
                                    "\n  // RF feed impedance: {}ohm".into(),
                                ),
                            },
                        })
                        .build(),
                    );
                }
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-004 — Residual Energy anomaly detection rule
// -----------------------------------------------------------------------------

#[derive(Debug)]
pub struct ResidualEnergyAnomalyRule;

impl ErcRule for ResidualEnergyAnomalyRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-004"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    #[allow(clippy::cast_precision_loss)]
    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        use synth_registry::ElectricalType;
        let mut out = Vec::new();
        for net in &board.nets {
            let is_power_net = net.endpoints.iter().any(|e| {
                board.pin(e.component, e.pin).is_some_and(|p| {
                    matches!(
                        p.electrical_type,
                        ElectricalType::PowerInput | ElectricalType::PowerOutput
                    )
                })
            }) || net.name.to_lowercase().contains("vcc")
                || net.name.to_lowercase().contains("vdd")
                || net.name.to_lowercase().contains("vbatt")
                || net.name.to_lowercase().contains("vbus");

            if !is_power_net {
                continue;
            }

            // Count distinct devices, not pin endpoints. One USB-C
            // receptacle exposes VBUS on four paralleled contacts; counting
            // each contact as a load made a single connector look like six.
            // Capacitors are the decoupling, and connectors/protection parts
            // do not consume the rail, so neither counts as a load.
            let mut load_components = std::collections::BTreeSet::new();
            let mut decoupling_components = std::collections::BTreeSet::new();
            for endpoint in &net.endpoints {
                let Some(component) = board.component(endpoint.component) else {
                    continue;
                };
                let kind = component
                    .part
                    .as_ref()
                    .map_or(component.kind.as_str(), |p| p.kind.as_str());
                if kind == "capacitor" {
                    decoupling_components.insert(endpoint.component);
                } else if !matches!(
                    kind,
                    "connector" | "jack" | "test_point" | "mounting_hole" | "fiducial"
                ) {
                    load_components.insert(endpoint.component);
                }
            }
            let pin_count = load_components.len();
            let decoupling_count = decoupling_components.len();

            let residual_score = (pin_count as f64) / ((decoupling_count as f64) + 1.0);
            if pin_count >= 3 && residual_score >= 3.0 {
                let first = &net.endpoints[0];
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "power net residual energy anomaly detected",
                    )
                    .location(Location::from_span(file.to_string(), first.source_span))
                    .expected(format!(
                        "decoupling capacitor density matching net load on `{}`",
                        net.name
                    ))
                    .found(format!(
                        "power net `{}` has {} load endpoints but only {} decoupling capacitor(s) (residual score {:.2} > 3.0σ threshold)",
                        net.name, pin_count, decoupling_count, residual_score
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .smt_constraint("(assert (<= residual_score 3.0))".to_string())
                    .build(),
                );
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-CRYSTAL-001 — crystal load capacitors must be balanced
// -----------------------------------------------------------------------------

/// A quartz crystal needs equal loading on both pins; a large mismatch
/// (e.g. C1 = 22 pF, C2 = 33 pF) shifts the parallel resonance and the
/// start-up margin. Emits a warning when the two load caps differ by
/// more than [`BALANCE_TOLERANCE`].
struct CrystalLoadCapBalanceRule;

/// Maximum acceptable fractional difference between the two load caps.
const BALANCE_TOLERANCE: f64 = 0.10;

impl ErcRule for CrystalLoadCapBalanceRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-CRYSTAL-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Analog
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if part.kind != "crystal" {
                continue;
            }

            // Collect the parsed load-capacitance on each pin. A healthy
            // crystal has exactly two load caps, one per pin.
            let mut pins: Vec<(PinId, f64)> = Vec::new();
            for (pin_idx, _) in part.pins.iter().enumerate() {
                let pid = PinId(pin_idx as u32);
                for (_net_id, net) in board.nets_containing(component.id, pid) {
                    for ep in &net.endpoints {
                        if ep.component == component.id {
                            continue;
                        }
                        let Some(other) = board.component(ep.component) else {
                            continue;
                        };
                        let Some(other_part) = other.part.as_ref() else {
                            continue;
                        };
                        if other_part.kind != "capacitor" {
                            continue;
                        }
                        if let Some(farads) = other.value.as_deref().and_then(parse_capacitance) {
                            pins.push((pid, farads));
                        }
                    }
                }
            }

            // Not a two-cap-per-pin crystal (missing, shared, or
            // unvalued caps) — leave that to the topology rules.
            if pins.len() != 2 || pins[0].0 == pins[1].0 {
                continue;
            }

            let (v0, v1) = (pins[0].1, pins[1].1);
            let larger = v0.max(v1);
            let smaller = v0.min(v1);
            if smaller / larger < 1.0 - BALANCE_TOLERANCE {
                out.push(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Warning,
                        "crystal load capacitors are unbalanced",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .expected(format!(
                        "load capacitors on {} within {:.0}% of each other",
                        component.describe(),
                        BALANCE_TOLERANCE * 100.0
                    ))
                    .found(format!(
                        "crystal {} load caps differ by {:.0}% ({} vs {})",
                        component.describe(),
                        (1.0 - smaller / larger) * 100.0,
                        fmt_farad(v0),
                        fmt_farad(v1)
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                );
            }
        }
        out
    }
}

/// Render a capacitance in farads back to a compact string for
/// diagnostics and BOM display.
pub fn fmt_farad(f: f64) -> String {
    if f >= 1e-6 {
        format!("{:.3}µF", f / 1e-6)
    } else if f >= 1e-9 {
        format!("{:.3}nF", f / 1e-9)
    } else {
        format!("{:.3}pF", f / 1e-12)
    }
}

#[derive(Debug)]
pub struct SchematicInvertedPowerSymbolRule;
impl ErcRule for SchematicInvertedPowerSymbolRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SCHEM-001"
    }
    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }
    fn check(&self, _board: &Board, _file: &str) -> Vec<Diagnostic> {
        Vec::new()
    }
}

#[derive(Debug)]
pub struct SchematicWireCrossingRule;
impl ErcRule for SchematicWireCrossingRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SCHEM-002"
    }
    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }
    fn check(&self, _board: &Board, _file: &str) -> Vec<Diagnostic> {
        Vec::new()
    }
}

#[derive(Debug)]
pub struct SchematicDecouplingDistanceRule;
impl ErcRule for SchematicDecouplingDistanceRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SCHEM-003"
    }
    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }
    fn check(&self, _board: &Board, _file: &str) -> Vec<Diagnostic> {
        Vec::new()
    }
}

#[derive(Debug)]
pub struct SchematicLongWireRule;
impl ErcRule for SchematicLongWireRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SCHEM-004"
    }
    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }
    fn check(&self, _board: &Board, _file: &str) -> Vec<Diagnostic> {
        Vec::new()
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-POWER-005 — Voltage domain mismatch across net endpoints
// -----------------------------------------------------------------------------

#[derive(Debug)]
pub struct PowerDomainMismatchRule;

impl PowerDomainMismatchRule {
    fn check_pin_voltages(
        &self,
        board: &Board,
        domain_map: &synth_ir::PowerDomainMap,
        net: &synth_ir::Net,
        file: &str,
        out: &mut Vec<Diagnostic>,
    ) {
        // On a signal, compare possible logic highs, not the nominal
        // net voltage (which may come from an open-drain pin).
        let drive = match domain_map.get(net.id) {
            Some(synth_ir::PowerDomainKind::Rail { nominal_v, .. }) => Some((*nominal_v, None)),
            Some(synth_ir::PowerDomainKind::Signal {
                max_tolerant_v: Some(_),
                ..
            }) if !net_is_supply(board, net) && !is_ground_net(board, net) => {
                deep_erc::highest_logic_driver(board, domain_map, net)
                    .map(|(component, pin, v)| (v, Some((component, pin))))
            }
            _ => None,
        };
        let Some((v_driver, driver)) = drive else {
            return;
        };
        for endpoint in &net.endpoints {
            let Some(component) = board.component(endpoint.component) else {
                continue;
            };
            let Some(pin) = board.pin(endpoint.component, endpoint.pin) else {
                continue;
            };
            let Some(v_max) = pin.voltage_max_v else {
                continue;
            };
            // Compare at IR precision so 2.09 V + 0.3 V includes exactly 2.39 V.
            if synth_ir::Voltage::from_v(v_driver) <= synth_ir::Voltage::from_v(v_max + 0.3) {
                continue;
            }
            let receiver = component.describe_pin(&pin.name);
            let diagnostic = DiagnosticBuilder::new(
                self.code(),
                Severity::Error,
                "voltage domain mismatch detected",
            )
            .location(Location::from_span(file.to_string(), endpoint.source_span))
            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
            .smt_constraint(format!("(assert (<= voltage_driver {v_max}))"));
            let diagnostic = if let Some((source, output)) = driver {
                if source.id == component.id && output.name == pin.name {
                    continue;
                }
                let sender = source.describe_pin(&output.name);
                let rail_v = pin.voltage_nominal_v.unwrap_or(v_max).min(v_max);
                diagnostic
                    .expected(format!("{receiver} to see at most {v_max} V"))
                    .found(format!(
                        "{sender} can drive net `{}` to {v_driver} V",
                        net.name
                    ))
                    .message(format!(
                        "{sender} can drive {v_driver} V into {receiver}, which has an absolute \
                         maximum of {v_max} V. Put a level shifter such as `txs0108e` between \
                         them, or drive the pin from a <= {rail_v} V rail."
                    ))
            } else {
                diagnostic
                    .expected(format!(
                        "endpoint {receiver} max safe voltage ({v_max}V) to tolerate driven voltage ({v_driver:.1}V)"
                    ))
                    .found(format!(
                        "{receiver} on net `{}` operates at {v_driver:.1}V domain, exceeding max safe voltage ({v_max}V)",
                        net.name
                    ))
            };
            out.push(diagnostic.build());
        }
    }
}

impl ErcRule for PowerDomainMismatchRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-POWER-005"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Power
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let domain_map = synth_ir::power_domains::infer_power_domains(board);

        for net in &board.nets {
            // Check if any level shifter or isolator component is on this net.
            let has_level_shifter = net.endpoints.iter().any(|e| {
                board
                    .component(e.component)
                    .and_then(|c| c.part.as_ref())
                    .is_some_and(synth_registry::Part::is_level_shifter)
            });
            if has_level_shifter {
                continue;
            }

            self.check_pin_voltages(board, &domain_map, net, file, &mut out);

            // Check for power outputs of different voltages on the same net.
            let power_outputs: Vec<_> = net
                .endpoints
                .iter()
                .filter_map(|e| {
                    let pin = board.pin(e.component, e.pin)?;
                    if pin.electrical_type == synth_registry::ElectricalType::PowerOutput {
                        let comp = board.component(e.component)?;
                        Some((comp, pin, e.source_span, pin.nominal_voltage_v()))
                    } else {
                        None
                    }
                })
                .collect();

            if power_outputs.len() >= 2 {
                let (c1, p1, _, v1_opt) = &power_outputs[0];
                let (c2, p2, span2, v2_opt) = &power_outputs[1];
                if let (Some(v1), Some(v2)) = (v1_opt, v2_opt)
                    && (v1 - v2).abs() > 0.3
                {
                    out.push(
                            DiagnosticBuilder::new(
                                self.code(),
                                Severity::Error,
                                "power rail voltage domain clash",
                            )
                            .location(Location::from_span(file.to_string(), *span2))
                            .expected("power outputs connected to the same net to operate at identical nominal voltages")
                            .found(format!(
                                "net `{}` connects {} ({:.1}V) and {} ({:.1}V)",
                                net.name,
                                c1.describe_pin(&p1.name),
                                v1,
                                c2.describe_pin(&p2.name),
                                v2
                            ))
                            .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                            .build(),
                        );
                }
            }
        }

        out
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-SUPPLY-001 — Supply Chain Stock / EOL warning
// -----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SupplyChainRule;

impl ErcRule for SupplyChainRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SUPPLY-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut diags = Vec::new();
        let Ok(cache) = synth_supply::SupplyCache::default_location() else {
            return diags;
        };

        for inst in &board.components {
            let Some(part) = &inst.part else {
                continue;
            };

            let target_pn = part
                .lcsc_pn
                .as_deref()
                .or(part.mpn.as_deref())
                .unwrap_or("");

            if target_pn.is_empty() {
                continue;
            }

            let status = cache
                .get("LCSC", target_pn)
                .or_else(|| cache.get("Nexar", target_pn));

            if let Some(s) = status
                && (s.lifecycle.is_problematic() || !s.in_stock)
            {
                let issue = if s.lifecycle == synth_supply::LifecycleStatus::Obsolete {
                    "marked Obsolete"
                } else if s.lifecycle == synth_supply::LifecycleStatus::Nrnd {
                    "marked Not Recommended for New Designs (NRND)"
                } else {
                    "out of stock (0 available)"
                };

                let ref_des = &inst.refdes;
                let part_id = &part.id;

                let mut b = DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    format!(
                        "Component {ref_des} ({part_id}) is {issue} at {} (PN: {})",
                        s.distributor, s.part_number
                    ),
                )
                .location(Location::from_span(file.to_string(), inst.source_span));

                if !part.substitutes.is_empty() {
                    let subs = part
                        .substitutes
                        .iter()
                        .map(synth_registry::PartId::as_str)
                        .collect::<Vec<_>>()
                        .join(", ");
                    b = b.message(format!("Known substitute parts in registry: {subs}"));
                }

                diags.push(b.build());
            }
        }

        diags
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-SUPPLY-002 — part has no distributor identity
// -----------------------------------------------------------------------------

/// `W-SYNTH-SUPPLY-001` reasons about cached stock/lifecycle for a
/// known part number; this rule fires one step earlier, when the
/// part has *no* number to look up. The exporter stamps hidden
/// `MPN`/`LCSC` fields and the fab BOM plugins read exactly those
/// spellings — a part with neither `mpn` nor `lcsc_pn` cannot be
/// quoted, checked for stock, or substituted at release. Generic
/// passives (`r_generic_0603`) are exempt: their value field plus
/// the generic footprint is orderable without a part number.
struct SourcingIdentityRule;

impl ErcRule for SourcingIdentityRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-SUPPLY-002"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if part.mpn.is_some() || part.lcsc_pn.is_some() {
                continue;
            }
            if part.id.as_str().starts_with("r_generic")
                || part.id.as_str().starts_with("c_generic")
            {
                continue;
            }
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "part has no distributor identity",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .primary_entity(EntityRef::Component {
                    id: component.refdes.clone(),
                })
                .expected(format!(
                    "part `{}` carries an `mpn` and/or `lcsc_pn` so the BOM is quotable",
                    part.id
                ))
                .found(format!(
                    "{} ({}) has neither `mpn` nor `lcsc_pn` — stock, pricing, and \
                     substitution checks (W-SYNTH-SUPPLY-001) cannot run for it",
                    component.describe(),
                    part.id,
                ))
                .message(format!(
                    "add mpn/lcsc_pn to `registry/parts/**/{}.synth.toml` (or a Tier-2 overlay)",
                    part.id
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-SUPPLY-003 — malformed per-instance LCSC part number
// -----------------------------------------------------------------------------

/// A component's own `lcsc_pn "…"` must look like an LCSC part number
/// (`C` followed by digits). Registry-supplied values are not checked here.
struct InstanceLcscFormatRule;

impl ErcRule for InstanceLcscFormatRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-SUPPLY-003"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        board
            .components
            .iter()
            .filter_map(|component| {
                let lcsc = component.properties.get("lcsc_pn")?;
                if synth_supply::types::looks_like_lcsc_part_number(lcsc) {
                    return None;
                }
                Some(
                    DiagnosticBuilder::new(
                        self.code(),
                        Severity::Error,
                        "malformed LCSC part number",
                    )
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .primary_entity(EntityRef::Component {
                        id: component.refdes.clone(),
                    })
                    .expected("an LCSC part number: `C` followed by digits, e.g. `C110776`")
                    .found(format!("{} has `lcsc_pn \"{lcsc}\"`", component.describe()))
                    .message("fix the `lcsc_pn` on this component declaration")
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .build(),
                )
            })
            .collect()
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-PART-UNVERIFIED — component uses a part without review
// -----------------------------------------------------------------------------

struct UnverifiedPartRule;

impl ErcRule for UnverifiedPartRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-PART-UNVERIFIED"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Board
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            if !part.is_unverified() {
                continue;
            }
            let source = part
                .provenance
                .as_ref()
                .map_or_default(|p| format!(" ({:?})", p.source));
            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Warning,
                    "component uses an unverified part",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .primary_entity(EntityRef::Component {
                    id: component.refdes.clone(),
                })
                .expected(format!(
                    "part `{}` carries a `reviewed_by` entry before fab export",
                    part.id
                ))
                .found(format!(
                    "part `{}` has no reviewer{} — escape to PCB/assembly is at your own risk",
                    part.id, source
                ))
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .suggested_fix(synth_diagnostics::Patch {
                    confidence: 0.3,
                    rationale: Some(format!(
                        "add reviewed_by to `registry/parts/**/{}.synth.toml` provenance",
                        part.id
                    )),
                    patch_consequence_preview: None,
                    kind: synth_diagnostics::PatchKind::InsertAt {
                        at: component.source_span.byte_end.saturating_sub(1),
                        text: String::new(),
                    },
                })
                .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// W-SYNTH-DIVIDER-001 — degenerate resistor-divider ratio
// -----------------------------------------------------------------------------

/// Value-based check on rail→R1→mid→R2→gnd dividers (the topology
/// `synth-layout` recognises as its `Divider` cluster). The compiler
/// cannot know the intended output voltage, but a divider whose
/// mid-point sits below 5% or above 95% of the rail is almost never
/// intended: the usual causes are R1/R2 swapped in placement or an
/// order-of-magnitude value typo (`10k` vs `100k`). Either resistor
/// with a missing or unparseable `value` vetoes the judgement;
/// non-rail-anchored resistor pairs (ladders, feedback networks)
/// never match, because the rail side must carry a power-output pin
/// and the foot side a ground pin.
struct DividerRatioRule;

fn net_has_power_output(board: &Board, net: &synth_ir::Net) -> bool {
    net.endpoints.iter().any(|e| {
        board
            .pin(e.component, e.pin)
            .is_some_and(|p| p.electrical_type == ElectricalType::PowerOutput)
    })
}

fn net_has_ground_pin(board: &Board, net: &synth_ir::Net) -> bool {
    net.endpoints.iter().any(|e| {
        board.pin(e.component, e.pin).is_some_and(|p| {
            matches!(
                p.electrical_type,
                ElectricalType::PowerInput | ElectricalType::GroundReference
            ) && {
                let n = p.name.to_lowercase();
                matches!(
                    n.as_str(),
                    "gnd" | "vss" | "vssa" | "vee" | "agnd" | "dgnd" | "vneg" | "ground"
                ) || n.starts_with("gnd")
                    || n.starts_with("vss")
            }
        })
    })
}

/// Whether a component is a board-edge part, so a net reaching it leaves the
/// design. Same notion as [`BOARD_EDGE_KINDS`] serves for the clock rules.
/// Whether a part is the antenna end of an RF link: an antenna, or the
/// connector (a u.FL, an SMA) a cable antenna attaches to.
fn is_antenna_end(board: &Board, id: ComponentId) -> bool {
    board
        .component(id)
        .and_then(|c| c.part.as_ref())
        .is_some_and(|p| p.kind.eq_ignore_ascii_case("antenna"))
        || is_board_edge(board, id)
}

fn is_test_pad(board: &Board, id: ComponentId) -> bool {
    board
        .component(id)
        .and_then(|c| c.part.as_ref())
        .is_some_and(|p| p.kind.eq_ignore_ascii_case("testpoint"))
}

fn is_board_edge(board: &Board, id: ComponentId) -> bool {
    board
        .component(id)
        .and_then(|c| c.part.as_ref())
        .is_some_and(|p| BOARD_EDGE_KINDS.contains(&p.kind.as_str()))
}

/// Whether a net is ground: an endpoint typed `ground_reference`, a pin named
/// for ground, or a net named for it.
fn is_ground_net(board: &Board, net: &synth_ir::Net) -> bool {
    if net_has_ground_pin(board, net) {
        return true;
    }
    if net.endpoints.iter().any(|e| {
        board
            .pin(e.component, e.pin)
            .is_some_and(|p| p.electrical_type == ElectricalType::GroundReference)
    }) {
        return true;
    }
    let lower = net.name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "gnd" | "vss" | "vssa" | "gnda" | "agnd" | "dgnd" | "ground" | "0v"
    ) || lower.starts_with("gnd")
        || lower.starts_with("vss")
}

/// Whether a connector's pin could be where power comes onto the board. A pin
/// made for a signal is not: wiring a supply pin to USB data does not power it.
/// A plain header pin is passive, and carries whatever it is given.
fn may_bring_power(pin: &synth_registry::Pin) -> bool {
    use synth_registry::ElectricalType as T;
    let signal = matches!(
        pin.electrical_type,
        T::DifferentialPositive
            | T::DifferentialNegative
            | T::Input
            | T::Output
            | T::ThreeStatable
            | T::OpenDrainLow
            | T::OpenDrainHigh
            | T::Clock
            | T::Rf
            | T::DoNotConnect
    );
    !signal && (pin.capabilities.is_empty() || pin.capabilities.contains(&PinCapability::UsbVbus))
}

/// Whether a passive sitting on `net` reaches a net that could be carrying
/// power in, which is what makes it a possible source for `E-SYNTH-POWER-003`.
///
/// A series element — ferrite bead, fuse, resistor — has its other terminal on
/// another rail. A capacitor never is one, whatever its other terminal is on.
fn passive_reaches_another_rail(board: &Board, net: NetId, component: ComponentId) -> bool {
    let Some(part) = board.component(component).and_then(|c| c.part.as_ref()) else {
        return false;
    };
    if part.kind == "capacitor" {
        return false;
    }
    (0..part.pins.len()).any(|idx| {
        board
            .nets_containing(component, PinId(u32::try_from(idx).unwrap_or(u32::MAX)))
            .any(|(id, other)| id != net && !is_ground_net(board, other))
    })
}

fn is_two_pin_resistor(board: &Board, id: ComponentId) -> bool {
    board.component(id).is_some_and(|c| {
        c.part
            .as_ref()
            .is_some_and(|p| p.kind == "resistor" && p.pins.len() == 2)
    })
}

impl ErcRule for DividerRatioRule {
    fn code(&self) -> &'static str {
        "W-SYNTH-DIVIDER-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Analog
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for r1 in &board.components {
            if !is_two_pin_resistor(board, r1.id) {
                continue;
            }
            // Try each pin as the mid-side pin; the other is the rail side.
            for mid_idx in [0u32, 1u32] {
                let rail_idx = 1 - mid_idx;
                let Some((_, mid_net)) = board.nets_containing(r1.id, PinId(mid_idx)).next() else {
                    continue;
                };
                // Mid net: exactly this resistor plus its partner.
                if mid_net.endpoints.len() != 2 {
                    continue;
                }
                let Some(partner_ep) = mid_net.endpoints.iter().find(|e| e.component != r1.id)
                else {
                    continue;
                };
                if !is_two_pin_resistor(board, partner_ep.component) {
                    continue;
                }
                let Some(r2) = board.component(partner_ep.component) else {
                    continue;
                };
                // Rail side must be a driven rail; foot side ground.
                let rail_ok = board
                    .nets_containing(r1.id, PinId(rail_idx))
                    .next()
                    .is_some_and(|(_, n)| net_has_power_output(board, n));
                if !rail_ok {
                    continue;
                }
                let r2_other: Vec<PinId> = r2.part.as_ref().map_or_default(|p| {
                    (0..p.pins.len())
                        .map(|i| PinId(i as u32))
                        .filter(|pid| *pid != partner_ep.pin)
                        .collect()
                });
                let gnd_ok = r2_other.into_iter().any(|pid| {
                    board
                        .nets_containing(r2.id, pid)
                        .next()
                        .is_some_and(|(_, n)| net_has_ground_pin(board, n))
                });
                if !gnd_ok {
                    continue;
                }
                let (Some(r1_ohms), Some(r2_ohms)) = (
                    r1.value.as_deref().and_then(parse_resistance),
                    r2.value.as_deref().and_then(parse_resistance),
                ) else {
                    continue;
                };
                if r1_ohms <= 0.0 || r2_ohms <= 0.0 {
                    continue;
                }
                let ratio = r2_ohms / (r1_ohms + r2_ohms);
                if !(0.05..=0.95).contains(&ratio) {
                    out.push(
                        DiagnosticBuilder::new(
                            self.code(),
                            Severity::Warning,
                            "degenerate resistor-divider ratio",
                        )
                        .location(Location::from_span(file.to_string(), r1.source_span))
                        .expected(
                            "divider mid-point between 5% and 95% of the rail \
                             (check R1/R2 placement and value magnitudes)",
                        )
                        .found(format!(
                            "{}/{} ratio gives mid at {:.1}% of rail",
                            r1.describe(),
                            r2.describe(),
                            ratio * 100.0,
                        ))
                        .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                        .build(),
                    );
                }
                // One judgement per divider: the partner resistor
                // would otherwise re-derive the same net from its
                // side only when it is also rail-driven, which the
                // power-output anchor above excludes.
                break;
            }
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-VALUE-001 — generic passive with no value
// -----------------------------------------------------------------------------

/// Schematic-quality plan Phase A1: a component whose registry part is
/// generic (`c_generic_*`, `r_generic_*`, `l_generic_*`) must declare a
/// `value`. Without one the schematic renders a stock-symbol default
/// (`C`, `R`) and the BOM carries the registry part id instead of an
/// orderable value.
///
/// The rule never silently picks a value: the topology inference below
/// is emitted as a `suggested_fix` patch (trailing attributes may appear
/// after a `{ … }` body, so appending ` value "…"` at the statement end
/// is valid in every component form).
struct GenericPassiveValueRule;

/// The generic-passive family of a registry part id, or `None` for
/// concrete parts (which carry their value in `mpn`/identity).
fn generic_passive_kind(part_id: &str) -> Option<&'static str> {
    if part_id.starts_with("c_generic_") {
        Some("capacitor")
    } else if part_id.starts_with("r_generic_") {
        Some("resistor")
    } else if part_id.starts_with("l_generic_") {
        Some("inductor")
    } else {
        None
    }
}

/// Infer a starting value from the topology the cluster classifier
/// already recognises: a cap on a rail the manifest requires decoupling
/// for, an I²C pull-up, an LED series resistor. Returns the value and
/// the human rationale recorded on the patch.
fn infer_generic_value(board: &Board, component: &Component, kind: &str) -> (String, String) {
    let Some(part) = component.part.as_ref() else {
        return (String::new(), String::new());
    };
    // Global nets on each of the component's pins, in pin order.
    let pin_nets: Vec<Option<&synth_ir::Net>> = (0..part.pins.len())
        .map(|i| {
            board
                // u32 cast is bounded: pin indexes come from the part's own pin list.
                .nets_containing(component.id, PinId(i as u32))
                .map(|(_, net)| net)
                .next()
        })
        .collect();

    if kind == "capacitor" {
        // A cap sitting on a net some other part requires decoupling
        // for takes that manifest value (an LDO's `10uF` rail cap, an
        // MCU's `100nF` decoupling cap).
        for net in pin_nets.iter().flatten() {
            for ep in &net.endpoints {
                if ep.component == component.id {
                    continue;
                }
                let Some(other) = board.component(ep.component) else {
                    continue;
                };
                let Some(other_part) = other.part.as_ref() else {
                    continue;
                };
                for decoupling in &other_part.required_decoupling {
                    let matches = other_part
                        .pins
                        .iter()
                        .position(|p| p.name == decoupling.net)
                        // u32 cast is bounded: position indexes the pin list.
                        .is_some_and(|idx| ep.pin == PinId(idx as u32));
                    if matches {
                        return (
                            decoupling.value.clone(),
                            format!(
                                "matches {} required decoupling ({} on {})",
                                other.describe(),
                                decoupling.value,
                                other.describe_pin(&decoupling.net),
                            ),
                        );
                    }
                }
            }
        }
        return (
            "100nF".to_string(),
            "generic decoupling guess — confirm against the rail's required value".to_string(),
        );
    }

    if kind == "resistor" {
        use synth_registry::PinCapability as Cap;
        let nets: Vec<&synth_ir::Net> = pin_nets.into_iter().flatten().collect();
        let net_pins_capability = |caps: &[PinCapability]| {
            nets.iter().any(|net| {
                net.endpoints.iter().any(|ep| {
                    board
                        .pin(ep.component, ep.pin)
                        .is_some_and(|p| p.capabilities.iter().any(|c| caps.contains(c)))
                })
            })
        };
        if net_pins_capability(&[Cap::I2cSda, Cap::I2cScl]) {
            return (
                "4.7k".to_string(),
                "I2C pull-up — confirm against the bus speed and rail".to_string(),
            );
        }
        let shares_net_with_led = nets.iter().any(|net| {
            net.endpoints.iter().any(|ep| {
                board
                    .component(ep.component)
                    .and_then(|c| c.part.as_ref())
                    .is_some_and(|p| p.kind == "led")
            })
        });
        if shares_net_with_led {
            return (
                "330R".to_string(),
                "LED series resistor guess — confirm against the LED current".to_string(),
            );
        }
        return (
            "10k".to_string(),
            "generic pull-up/pull-down guess — confirm against the circuit".to_string(),
        );
    }

    (
        "10uH".to_string(),
        "generic inductor guess — confirm against the circuit".to_string(),
    )
}

impl ErcRule for GenericPassiveValueRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-VALUE-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::RequiredSupport
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for component in &board.components {
            if component.value.is_some() {
                continue;
            }
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let Some(kind) = generic_passive_kind(part.id.as_str()) else {
                continue;
            };
            let (inferred, rationale) = infer_generic_value(board, component, kind);
            out.push(
                DiagnosticBuilder::new(self.code(), Severity::Error, "generic passive with no value")
                    .location(Location::from_span(file.to_string(), component.source_span))
                    .primary_entity(EntityRef::Component {
                        id: component.refdes.clone(),
                    })
                    .expected(format!(
                        "{} declares `value \"…\"` so the schematic and BOM carry an orderable value",
                        component.describe(),
                    ))
                    .found(format!(
                        "no `value` on generic {kind} (part `{}`) — the schematic renders a \
                         stock-symbol default and the BOM falls back to the part id",
                        part.id,
                    ))
                    .message(format!(
                        "add `value \"{inferred}\"` to {} ({rationale})",
                        component.describe(),
                    ))
                    .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                    .suggested_fix(synth_diagnostics::Patch {
                        confidence: 0.7,
                        rationale: Some(format!(
                            "inferred `{inferred}` from topology ({rationale}) — verify before accepting"
                        )),
                        patch_consequence_preview: None,
                        kind: PatchKind::InsertAt {
                            at: component.source_span.byte_end,
                            text: format!(" value \"{inferred}\""),
                        },
                    })
                    .build(),
            );
        }
        out
    }
}

// -----------------------------------------------------------------------------
// E-SYNTH-PIN-001 — a declared pin must exist as a pad on the footprint
// -----------------------------------------------------------------------------

/// Cross-checks every registry part's declared pin numbers against the pads
/// actually present in its `kicad_footprint`.
///
/// This is the check that catches the failure mode where a part declares
/// plausible-looking pin numbers that no real package uses. A QFN-73
/// ball-grid part declares balls (`A22`, `AC13`, `H23`); a registry that
/// lists them as `47`, `32`, `23` lowers cleanly, wires cleanly, and ERCs
/// cleanly — every net connects to a pad that does not exist, so the board
/// is unbuildable and nothing complains until fab. Comparing the declared
/// numbers to the footprint's pad list is the only place that mismatch is
/// visible.
///
/// Blocking. A net bound to a nonexistent pad cannot be routed, and a
/// router that silently drops it produces a board that looks routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FootprintPinCrossCheckRule;

impl ErcRule for FootprintPinCrossCheckRule {
    fn code(&self) -> &'static str {
        "E-SYNTH-PIN-001"
    }

    fn category(&self) -> ErcCategory {
        ErcCategory::Geometry
    }

    fn check(&self, board: &Board, file: &str) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        // One report per part, not per pin: a package whose numbering is
        // wrong is wrong as a set, and eight separate errors bury the cause.
        let mut reported: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();

        for component in &board.components {
            let Some(part) = component.part.as_ref() else {
                continue;
            };
            let Some(lib_id) = part.kicad_footprint.as_deref() else {
                continue;
            };
            if !reported.insert(part.id.as_str()) {
                continue;
            }
            // A footprint that will not resolve is E-SYNTH-EXPORT-001's job;
            // reporting it here too would double-count one problem.
            let Some(pads) = synth_layout::kicad_footprint_loader::pads(lib_id) else {
                continue;
            };
            let pad_numbers: std::collections::HashSet<&str> =
                pads.iter().map(|p| p.number.as_str()).collect();

            let missing: Vec<&str> = part
                .pins
                .iter()
                .map(|p| p.number.0.as_str())
                .filter(|n| !pad_numbers.contains(n))
                .collect();

            if missing.is_empty() {
                continue;
            }

            let sample = missing
                .iter()
                .take(6)
                .copied()
                .collect::<Vec<_>>()
                .join(", ");
            let more = missing.len().saturating_sub(6);
            let shown = if more == 0 {
                sample
            } else {
                format!("{sample}, +{more} more")
            };

            out.push(
                DiagnosticBuilder::new(
                    self.code(),
                    Severity::Error,
                    "part pin numbers do not exist as pads on its footprint",
                )
                .location(Location::from_span(file.to_string(), component.source_span))
                .expected(format!(
                    "every pin number in part `{}` to be a pad of `{lib_id}`",
                    part.id
                ))
                .found(format!(
                    "{missing_len} of {total} pin(s) have no matching pad: {shown}",
                    missing_len = missing.len(),
                    total = part.pins.len(),
                ))
                .message(
                    "The pin numbers and the footprint disagree, so every net on \
                     these pins connects to a pad that does not exist. Either the \
                     package uses ball/grid designators (e.g. aQFN `A22`, `AC13`) \
                     rather than linear numbers, or the part points at the wrong \
                     footprint. Fix the pin numbers in the part definition, or \
                     repoint `kicad_footprint` at the package this part actually is.",
                )
                .primary_entity(EntityRef::Component {
                    id: component.refdes.clone(),
                })
                .explanation_url(format!("synth.docs/diagnostics/{}", self.code()))
                .build(),
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_registry::{ElectricalType, Lifecycle, Part, PartId, Pin, PinNumber};

    #[test]
    fn test_residual_energy_anomaly_rule_code() {
        let rule = ResidualEnergyAnomalyRule;
        assert_eq!(rule.code(), "E-SYNTH-POWER-004");
        assert_eq!(rule.category(), ErcCategory::Power);
    }

    #[test]
    fn test_crystal_load_cap_balance_rule_code() {
        let rule = CrystalLoadCapBalanceRule;
        assert_eq!(rule.code(), "E-SYNTH-CRYSTAL-001");
        assert_eq!(rule.category(), ErcCategory::Analog);
    }

    fn waiver_board(reason: &str) -> Board {
        use synth_diagnostics::Span;
        let mut board = bare_board(None);
        board.waivers = vec![synth_ir::Waiver {
            code: "W-SYNTH-CONNECT-009".into(),
            target: "D1".into(),
            reason: reason.into(),
            overrides: false,
            source_span: Span::new(0, 1),
        }];
        board
    }

    fn warning(code: &str, found: &str) -> Diagnostic {
        DiagnosticBuilder::new(code, Severity::Warning, "accepted finding")
            .found(found)
            .build()
    }

    #[test]
    fn a_waiver_marks_a_warning_without_dropping_it() {
        let board = waiver_board("LED sinks current");
        let mut diagnostics = vec![warning("W-SYNTH-CONNECT-009", "D1 has no pull-up")];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].severity, Severity::Warning);
        let note = diagnostics[0].waived.as_ref().expect("waived");
        assert_eq!(note.target, "D1");
        assert_eq!(note.reason, "LED sinks current");
    }

    #[test]
    fn a_waiver_cannot_accept_a_blocking_finding() {
        let board = waiver_board("accept");
        let mut diagnostics = vec![
            DiagnosticBuilder::new("W-SYNTH-CONNECT-009", Severity::Error, "short")
                .found("D1 is shorted")
                .build(),
        ];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none());
        assert!(diagnostics.iter().any(|d| d.code == "E-SYNTH-WAIVER-002"));
    }

    #[test]
    fn a_waiver_names_its_target_not_a_longer_refdes() {
        let board = waiver_board("LED sinks current");
        let mut diagnostics = vec![
            warning("W-SYNTH-CONNECT-009", "D10 has no pull-up"),
            warning("W-SYNTH-CONNECT-009", "LED1 has no pull-up"),
            warning("W-SYNTH-CONNECT-009", "D1.k has no pull-up"),
        ];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none(), "D1 does not waive D10");
        assert!(diagnostics[1].waived.is_none(), "D1 does not waive LED1");
        assert!(diagnostics[2].waived.is_some(), "D1 covers its own pin");
    }

    #[test]
    fn a_one_letter_target_matches_no_finding_text() {
        let mut board = waiver_board("accept");
        board.waivers[0].target = "D".into();
        let mut diagnostics = vec![warning("W-SYNTH-CONNECT-009", "D has no pull-up")];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none());
    }

    #[test]
    fn a_waiver_without_a_reason_is_an_error() {
        let board = waiver_board("   ");
        let mut diagnostics = vec![warning("W-SYNTH-CONNECT-009", "D1")];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none());
        assert!(diagnostics.iter().any(|d| d.code == "E-SYNTH-WAIVER-003"));
    }

    #[test]
    fn a_stale_waiver_is_reported() {
        let board = waiver_board("accept");
        let mut diagnostics = vec![warning("W-SYNTH-CONNECT-009", "D2 has no pull-up")];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none());
        assert!(diagnostics.iter().any(|d| d.code == "W-SYNTH-WAIVER-001"));
    }

    #[test]
    fn an_unreviewed_part_warning_cannot_be_waived() {
        use synth_diagnostics::Span;
        let mut board = bare_board(None);
        board.waivers = vec![synth_ir::Waiver {
            code: "W-SYNTH-PART-UNVERIFIED".into(),
            target: "U1".into(),
            reason: "will review later".into(),
            overrides: false,
            source_span: Span::new(0, 1),
        }];
        let mut diagnostics = vec![warning("W-SYNTH-PART-UNVERIFIED", "U1 is unreviewed")];
        apply_waivers(&board, "b.synth", &mut diagnostics);
        assert!(diagnostics[0].waived.is_none());
        assert!(diagnostics.iter().any(|d| d.code == "E-SYNTH-WAIVER-002"));
    }

    #[test]
    fn an_unsupported_claim_is_blocking_and_experimental_is_a_warning() {
        use synth_diagnostics::Span;
        use synth_ir::Claim;
        let mut board = bare_board(None);
        board.claims = vec![Claim {
            name: "iec61508_sil3".into(),
            experimental: false,
            source_span: Span::new(0, 1),
        }];
        let errors = run_erc(&board, "claim.synth");
        assert!(
            errors.iter().any(|d| d.code == "E-SYNTH-CLAIM-001"
                && d.severity == synth_diagnostics::Severity::Error),
            "{errors:?}"
        );
        board.claims[0].experimental = true;
        let warnings = run_erc(&board, "claim.synth");
        assert!(
            warnings.iter().any(|d| d.code == "W-SYNTH-CLAIM-002"
                && d.severity == synth_diagnostics::Severity::Warning),
            "{warnings:?}"
        );
        assert!(!warnings.iter().any(|d| d.code == "E-SYNTH-CLAIM-001"));
    }

    /// An empty board naming `manufacturer`, with no process requirements.
    fn bare_board(manufacturer: Option<&str>) -> Board {
        use synth_diagnostics::Span;
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "t".into(),
            layers: 4,
            manufacturer: manufacturer.map(str::to_string),
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    #[test]
    fn a_layer_count_the_exporter_cannot_write_is_rejected_without_a_stackup() {
        let mut board = bare_board(None);
        board.layers = 34;
        let diagnostics = run_erc(&board, "b.synth");
        let finding = diagnostics
            .iter()
            .find(|d| d.code == "E-SYNTH-STACKUP-001")
            .expect("layers 34 must be a blocking finding even with no stackup");
        assert_eq!(finding.severity, Severity::Error);
        assert!(
            finding.expected.as_deref().is_some_and(
                |expected| expected.contains("even number of copper layers from 2 through 32")
            ),
            "{finding:?}"
        );
    }

    /// [`bare_board`] that declares it needs via-in-pad.
    fn board_requiring_via_in_pad(manufacturer: Option<&str>) -> Board {
        let mut board = bare_board(manufacturer);
        board
            .required_processes
            .insert(synth_ir::ProcessRequirement::ViaInPad);
        board
    }

    /// JLCPCB fills a via in a pad by default from six layers: a board of
    /// that many needs no dearer tier to ask for it, and a thinner one does.
    #[test]
    fn via_in_pad_is_offered_on_the_ordinary_build_from_six_layers() {
        let rule = RequiredProcessOfferedRule {
            via_in_pad_override: false,
        };
        let mut board = board_requiring_via_in_pad(Some("jlcpcb"));
        board.layers = 4;
        assert_eq!(rule.check(&board, "test.synth").len(), 1);
        board.layers = 10;
        assert!(rule.check(&board, "test.synth").is_empty());
    }

    /// `jlcpcb_advanced` is not `jlc-advanced`, and resolves to the standard
    /// floor without a word; the declaration is where that gets said.
    #[test]
    fn a_misspelt_tier_is_warned_and_a_loose_vendor_name_is_not() {
        let bad = bare_board(Some("jlcpcb_advanced"));
        let found = ManufacturerNameRecognisedRule.check(&bad, "test.synth");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "W-SYNTH-PROCESS-001");
        assert_eq!(found[0].severity, Severity::Warning);

        for ok in [
            "jlc-advanced",
            "jlc-filled-via",
            "jlc-standard",
            "jlcpcb",
            "PCBWay standard",
            "oshpark",
        ] {
            let board = bare_board(Some(ok));
            assert!(
                ManufacturerNameRecognisedRule
                    .check(&board, "test.synth")
                    .is_empty(),
                "{ok} is a recognised name"
            );
        }
        assert!(
            ManufacturerNameRecognisedRule
                .check(&bare_board(None), "test.synth")
                .is_empty()
        );
    }

    /// A surcharged tier is quoted against a stackup. Without this, a
    /// 2-layer board could name `jlc-advanced`, clear the 0.2 mm drill and
    /// via-in-pad checks against a floor no fabricator had agreed to, and be
    /// reported fabrication-ready.
    #[test]
    fn an_advanced_tier_is_refused_on_a_layer_count_it_is_not_sold_for() {
        let mut board = bare_board(Some("jlc-advanced"));
        board.layers = 2;
        let found = ProcessLayerApplicabilityRule.check(&board, "test.synth");

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "E-SYNTH-PROCESS-006");
        assert_eq!(found[0].severity, Severity::Error);
        assert!(
            found[0]
                .found
                .as_deref()
                .is_some_and(|f| f.contains("2-layer")),
            "the finding names the stackup that cannot buy it: {:?}",
            found[0].found
        );
    }

    #[test]
    fn an_advanced_tier_is_accepted_on_the_layer_counts_it_is_sold_for() {
        for layers in [4_u32, 6] {
            let mut board = bare_board(Some("jlc-advanced"));
            board.layers = layers;
            assert!(
                ProcessLayerApplicabilityRule
                    .check(&board, "test.synth")
                    .is_empty(),
                "jlc-advanced is offered on {layers} layers"
            );
        }
    }

    /// A stock tier carries the fabricator's baseline floors, which do not
    /// depend on the stackup, so the rule must not start refusing the boards
    /// that were building before it existed.
    #[test]
    fn a_stock_tier_is_offered_on_any_layer_count() {
        for name in ["jlcpcb", "jlc-standard", "pcbway", "oshpark"] {
            for layers in [2_u32, 4, 6] {
                let mut board = bare_board(Some(name));
                board.layers = layers;
                assert!(
                    ProcessLayerApplicabilityRule
                        .check(&board, "test.synth")
                        .is_empty(),
                    "{name} on {layers} layers is a baseline floor"
                );
            }
        }
    }

    /// An undeclared manufacturer is not a declared process, so this rule has
    /// nothing to say about it; `RequiredProcessOfferedRule` is what stops a
    /// board reaching a capability by leaving the tier unstated.
    #[test]
    fn an_undeclared_manufacturer_is_not_this_rules_business() {
        let mut board = bare_board(None);
        board.layers = 2;
        assert!(
            ProcessLayerApplicabilityRule
                .check(&board, "test.synth")
                .is_empty()
        );
    }

    #[test]
    fn a_tier_that_sells_the_fill_satisfies_the_requirement() {
        let board = board_requiring_via_in_pad(Some("jlc-filled-via"));

        assert!(
            RequiredProcessOfferedRule {
                via_in_pad_override: false
            }
            .check(&board, "test.synth")
            .is_empty()
        );
    }

    /// A refusal that names no way out leaves an agent guessing at profile
    /// names; one run tried `jlcpcb` and `jlc-advanced` and gave up.
    #[test]
    fn the_refusal_names_the_profile_that_offers_the_process() {
        let board = board_requiring_via_in_pad(Some("jlcpcb"));
        let reported = RequiredProcessOfferedRule {
            via_in_pad_override: false,
        }
        .check(&board, "test.synth");
        assert_eq!(reported.len(), 1);
        let found = reported[0].found.clone().unwrap_or_default();
        assert!(
            found.contains("manufacturer \"jlc-filled-via\""),
            "the refusal must name the profile to declare: {found}"
        );
    }

    #[test]
    fn an_operator_override_silences_only_the_requirement_it_signed_for() {
        // `--krt-allow-via-in-pad` is an operator taking responsibility for
        // one panel. It has to reach this rule, or the override is
        // documentation for something that cannot happen: ERC runs before the
        // router, so the board failed here and the export stopped first.
        let board = board_requiring_via_in_pad(Some("jlcpcb"));

        let reported = RequiredProcessOfferedRule {
            via_in_pad_override: false,
        }
        .check(&board, "test.synth");
        assert_eq!(reported.len(), 1, "without the override the rule reports");
        assert_eq!(reported[0].code, "E-SYNTH-PROCESS-002");

        let overridden = RequiredProcessOfferedRule {
            via_in_pad_override: true,
        }
        .check(&board, "test.synth");
        assert!(
            overridden.is_empty(),
            "an operator who signed for via-in-pad silences it: {overridden:?}"
        );
    }

    #[test]
    fn a_standard_tier_cannot_build_what_the_board_requires() {
        let board = board_requiring_via_in_pad(Some("jlcpcb"));
        let found = RequiredProcessOfferedRule {
            via_in_pad_override: false,
        }
        .check(&board, "test.synth");

        assert_eq!(found.len(), 1);
        assert_eq!(found[0].code, "E-SYNTH-PROCESS-002");
        assert_eq!(found[0].severity, Severity::Error);
        assert!(
            found[0]
                .found
                .as_deref()
                .is_some_and(|f| f.contains("jlc-standard")),
            "the refusal must name the tier that refused: {:?}",
            found[0].found
        );
    }

    /// Leaving the manufacturer unstated must not be a way to reach a
    /// capability. It resolves the way the router and the DRC resolve it,
    /// which is to the standard tier.
    #[test]
    fn an_undeclared_manufacturer_offers_nothing_extra() {
        let board = board_requiring_via_in_pad(None);

        assert_eq!(
            RequiredProcessOfferedRule {
                via_in_pad_override: false
            }
            .check(&board, "test.synth")
            .len(),
            1
        );
    }

    /// A class with via geometry, on whichever tier `manufacturer` names.
    fn board_with_via(
        manufacturer: Option<&str>,
        diameter_mm: Option<f64>,
        drill_mm: Option<f64>,
    ) -> Board {
        use synth_diagnostics::Span;
        let mut board = bare_board(manufacturer);
        board.netclasses = vec![synth_ir::NetClass {
            name: "ESCAPE".to_string(),
            trace_width: None,
            clearance: None,
            max_length: None,
            max_skew: None,
            edge_rate: None,
            via_diameter: diameter_mm.map(synth_ir::Length::from_mm),
            via_drill: drill_mm.map(synth_ir::Length::from_mm),
            color: None,
            impedance: None,
            current: None,
            plane: false,
            plane_layers: Vec::new(),
            layers: Vec::new(),
            voltage: None,
            protected: None,
            target_length: None,
            length_reference: None,
            source_span: Span::new(0, 0),
        }];
        board
    }

    #[test]
    fn a_via_at_the_tier_floor_is_accepted() {
        // JLC standard: 0.2 mm drill, 0.13 mm ring. 0.46 over 0.20 is exactly
        // the smallest via the tier permits, which the escape arithmetic uses.
        let board = board_with_via(Some("jlcpcb"), Some(0.46), Some(0.20));

        assert!(
            DeclaredViaGeometryRule
                .check(&board, "test.synth")
                .is_empty()
        );
    }

    #[test]
    fn a_via_with_a_0_2_mm_drill_and_a_0_2_mm_ring_is_accepted() {
        // JLC standard: 0.2 mm is its preferred minimum via hole, and a 0.6 mm
        // pad over it leaves a 0.2 mm ring, which clears the 0.13 mm floor and
        // the 0.20 mm ring its DFM check asks for.
        let board = board_with_via(Some("jlcpcb"), Some(0.60), Some(0.20));

        assert!(
            DeclaredViaGeometryRule
                .check(&board, "test.synth")
                .is_empty()
        );
    }

    #[test]
    fn a_drill_below_the_tier_floor_is_refused() {
        let board = board_with_via(Some("jlcpcb"), Some(0.45), Some(0.15));
        let found = DeclaredViaGeometryRule.check(&board, "test.synth");

        assert!(found.iter().any(|d| d.code == "E-SYNTH-PROCESS-003"));
        assert!(
            found
                .iter()
                .any(|d| d.found.as_deref().is_some_and(|f| f.contains("0.150 mm"))),
            "the refusal must quote the drill asked for: {found:?}"
        );
    }

    #[test]
    fn a_ring_below_the_tier_floor_is_refused() {
        // 0.40 over 0.30 is a 0.05 mm ring against a 0.13 mm floor.
        let board = board_with_via(Some("jlcpcb"), Some(0.40), Some(0.30));
        let found = DeclaredViaGeometryRule.check(&board, "test.synth");

        assert_eq!(found.len(), 1);
        assert!(
            found[0]
                .expected
                .as_deref()
                .is_some_and(|e| e.contains("annular ring"))
        );
    }

    /// Declaring one half is judged against the default for the other, which
    /// is the geometry the board actually exports.
    #[test]
    fn declaring_only_a_diameter_is_judged_against_the_default_drill() {
        // 0.30 diameter over the 0.30 default drill: no copper at all.
        let board = board_with_via(Some("jlcpcb"), Some(0.30), None);
        let found = DeclaredViaGeometryRule.check(&board, "test.synth");

        assert_eq!(found.len(), 1, "a hole is one finding, not two");
        assert!(
            found[0]
                .found
                .as_deref()
                .is_some_and(|f| f.contains("no copper"))
        );
    }

    /// A class that declares neither is making no claim about its vias, so
    /// the default must not be judged as though the board had asked for it.
    #[test]
    fn a_class_declaring_no_via_geometry_is_not_judged() {
        let board = board_with_via(Some("jlcpcb"), None, None);

        assert!(
            DeclaredViaGeometryRule
                .check(&board, "test.synth")
                .is_empty()
        );
    }

    #[test]
    fn a_board_requiring_nothing_is_not_judged() {
        let board = bare_board(Some("jlcpcb"));

        assert!(
            RequiredProcessOfferedRule {
                via_in_pad_override: false
            }
            .check(&board, "test.synth")
            .is_empty()
        );
    }

    fn pin(name: &str, t: ElectricalType) -> Pin {
        Pin {
            name: name.into(),
            number: PinNumber(name.into()),
            electrical_type: t,
            capabilities: vec![],
            required: false,
            footprint_only: false,
            internal_pull: None,
            joins: None,
            unit: None,
            voltage_max_v: None,
            voltage_min_v: None,
            voltage_nominal_v: None,
            drive: None,
            gate: None,
            pwm: None,
        }
    }

    /// Board carrying one part whose `kicad_footprint` is `footprint` and
    /// whose pins are `pin_numbers`, for the footprint/pin cross-check.
    fn footprint_crosscheck_board(part_id: &str, footprint: &str, pin_numbers: &[&str]) -> Board {
        use synth_diagnostics::Span;
        let pins: Vec<Pin> = pin_numbers
            .iter()
            .map(|n| Pin {
                name: (*n).into(),
                number: PinNumber((*n).into()),
                electrical_type: ElectricalType::Passive,
                capabilities: vec![],
                required: false,
                footprint_only: false,
                internal_pull: None,
                joins: None,
                unit: None,
                voltage_max_v: None,
                voltage_min_v: None,
                voltage_nominal_v: None,
                drive: None,
                gate: None,
                pwm: None,
            })
            .collect();
        let mut p = part(part_id, "mcu", pins);
        p.kicad_footprint = Some(footprint.into());
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "t".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![Component {
                id: ComponentId(0),
                refdes: "U1".into(),
                kind: "mcu".into(),
                part: Some(p),
                value: None,
                dnp: false,
                properties: std::collections::BTreeMap::new(),
                placement_hint: None,
                escape: None,
                group: None,
                sheet: None,
                source_span: Span::new(0, 0),
            }],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    /// A stock KiCad 2-pad footprint. Used as a resolvable target so the
    /// cross-check has real pads to compare against without depending on any
    /// particular part being in the seed registry.
    const TWO_PAD_FOOTPRINT: &str = "Resistor_SMD:R_0603_1608Metric";

    #[test]
    fn footprint_pin_crosscheck_flags_a_pad_that_does_not_exist() {
        // `R_0603_1608Metric` has pads 1 and 2. A part claiming a pad 99 is
        // the fictional-pin failure this rule exists to catch.
        let board = footprint_crosscheck_board("t", TWO_PAD_FOOTPRINT, &["1", "99"]);
        let diags = run_erc(&board, "t.synth");
        let diag = diags
            .iter()
            .find(|d| d.code == "E-SYNTH-PIN-001")
            .expect("a pin with no matching pad must error");
        assert_eq!(diag.severity, Severity::Error, "must block");
        let found = diag.found.as_deref().unwrap_or("");
        assert!(found.contains("99"), "must name the bad pin: {found}");
        assert!(
            !found.contains("1,"),
            "must not list the pad that does exist: {found}"
        );
    }

    #[test]
    fn footprint_pin_crosscheck_is_quiet_when_every_pin_has_a_pad() {
        let board = footprint_crosscheck_board("t", TWO_PAD_FOOTPRINT, &["1", "2"]);
        let diags = run_erc(&board, "t.synth");
        assert!(
            !diags.iter().any(|d| d.code == "E-SYNTH-PIN-001"),
            "matching pins must not report: {diags:?}"
        );
    }

    #[test]
    fn footprint_pin_crosscheck_defers_to_the_export_gate_for_unresolvable_footprints() {
        // A footprint that does not resolve is E-SYNTH-EXPORT-001's job. This
        // rule must stay silent rather than double-report one problem.
        let board = footprint_crosscheck_board("t", "NoSuchLib:NoSuchPart", &["1", "2"]);
        let diags = run_erc(&board, "t.synth");
        assert!(
            !diags.iter().any(|d| d.code == "E-SYNTH-PIN-001"),
            "unresolvable footprint is not this rule's finding: {diags:?}"
        );
    }

    #[test]
    fn footprint_pin_crosscheck_reports_one_diagnostic_per_part_not_per_pin() {
        let board = footprint_crosscheck_board("t", TWO_PAD_FOOTPRINT, &["7", "8", "9"]);
        let diags = run_erc(&board, "t.synth");
        let n = diags.iter().filter(|d| d.code == "E-SYNTH-PIN-001").count();
        assert_eq!(n, 1, "a mis-numbered package is one problem, not three");
    }

    fn part(id: &str, kind: &str, pins: Vec<Pin>) -> Part {
        Part {
            id: PartId(id.into()),
            kind: kind.into(),
            description: None,
            version: 0,
            lifecycle: Lifecycle::default(),
            signed_by: vec![],
            substitutes: vec![],
            mpn: None,
            lcsc_pn: None,
            pins,
            required_decoupling: vec![],
            kicad_symbol: None,
            kicad_footprint: None,
            footprint_dimensions: None,
            operating_conditions: None,
            provenance: None,
            spice: None,
        }
    }

    #[allow(clippy::too_many_lines)] // one literal board, spelled out field by field
    fn divider_test_board(r1_value: Option<&str>, r2_value: Option<&str>) -> Board {
        use synth_diagnostics::Span;
        use synth_ir::{Net, NetEndpoint, NetId};
        use synth_registry::{ElectricalType, Part, Pin};

        let reg = part(
            "reg",
            "regulator",
            vec![
                pin("vin", ElectricalType::PowerInput),
                pin("gnd", ElectricalType::PowerInput),
                pin("vout", ElectricalType::PowerOutput),
            ],
        );
        let r = |pins: Vec<Pin>| part("r", "resistor", pins);
        let rpins = || {
            vec![
                pin("p1", ElectricalType::Passive),
                pin("p2", ElectricalType::Passive),
            ]
        };
        let ep = |c: u32, p: u32| NetEndpoint {
            component: ComponentId(c),
            pin: PinId(p),
            source_span: Span::new(0, 0),
        };
        let comp = |i: u32, refdes: &str, kind: &str, p: Part, value: Option<&str>| Component {
            id: ComponentId(i),
            refdes: refdes.into(),
            kind: kind.into(),
            part: Some(p),
            value: value.map(str::to_string),
            dnp: false,
            properties: std::collections::BTreeMap::new(),
            placement_hint: None,
            escape: None,
            group: None,
            sheet: None,
            source_span: Span::new(0, 0),
        };
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            revision: None,
            components: vec![
                comp(0, "U1", "regulator", reg, None),
                comp(1, "R1", "resistor", r(rpins()), r1_value),
                comp(2, "R2", "resistor", r(rpins()), r2_value),
            ],
            nets: vec![
                Net {
                    id: NetId(0),
                    name: "rail".into(),
                    auto_named: false,
                    endpoints: vec![ep(0, 2), ep(1, 0)],
                    netclass: None,
                    voltage: None,
                },
                Net {
                    id: NetId(1),
                    name: "mid".into(),
                    auto_named: false,
                    endpoints: vec![ep(1, 1), ep(2, 0)],
                    netclass: None,
                    voltage: None,
                },
                Net {
                    id: NetId(2),
                    name: "gnd".into(),
                    auto_named: false,
                    endpoints: vec![ep(0, 1), ep(2, 1)],
                    netclass: None,
                    voltage: None,
                },
            ],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    #[allow(clippy::too_many_lines)] // one literal board, spelled out field by field
    fn decoupling_test_board(cap_value: Option<&str>) -> Board {
        use synth_diagnostics::Span;
        use synth_ir::{Net, NetEndpoint, NetId};
        use synth_registry::RequiredDecoupling;
        let mut reg = part(
            "reg",
            "regulator",
            vec![
                pin("vin", ElectricalType::PowerInput),
                pin("gnd", ElectricalType::PowerInput),
                pin("vout", ElectricalType::PowerOutput),
            ],
        );
        reg.required_decoupling = vec![RequiredDecoupling {
            net: "vin".into(),
            value: "10u".into(),
            count: 1,
            max_distance_mm: None,
            to: None,
            through: None,
            when_supply_over_v: None,
        }];
        let cap = part(
            "c",
            "capacitor",
            vec![
                pin("p1", ElectricalType::Passive),
                pin("p2", ElectricalType::Passive),
            ],
        );
        let ep = |c: u32, p: u32| NetEndpoint {
            component: ComponentId(c),
            pin: PinId(p),
            source_span: Span::new(0, 0),
        };
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![
                Component {
                    id: ComponentId(0),
                    refdes: "U1".into(),
                    kind: "regulator".into(),
                    part: Some(reg),
                    value: None,
                    dnp: false,
                    properties: std::collections::BTreeMap::new(),
                    placement_hint: None,
                    escape: None,
                    group: None,
                    sheet: None,
                    source_span: Span::new(0, 0),
                },
                Component {
                    id: ComponentId(1),
                    refdes: "C1".into(),
                    kind: "capacitor".into(),
                    part: Some(cap),
                    value: cap_value.map(str::to_string),
                    dnp: false,
                    properties: std::collections::BTreeMap::new(),
                    placement_hint: None,
                    escape: None,
                    group: None,
                    sheet: None,
                    source_span: Span::new(0, 0),
                },
            ],
            nets: vec![
                Net {
                    id: NetId(0),
                    name: "vin_net".into(),
                    auto_named: false,
                    endpoints: vec![ep(0, 0), ep(1, 0)],
                    netclass: None,
                    voltage: None,
                },
                Net {
                    id: NetId(1),
                    name: "gnd".into(),
                    auto_named: false,
                    endpoints: vec![ep(0, 1), ep(1, 1)],
                    netclass: None,
                    voltage: None,
                },
            ],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    fn identity_test_part(id: &str, mpn: Option<&str>, lcsc: Option<&str>) -> synth_registry::Part {
        use synth_registry::{Lifecycle, Part, PartId};
        Part {
            id: PartId(id.into()),
            kind: "sensor".into(),
            description: None,
            version: 0,
            lifecycle: Lifecycle::default(),
            signed_by: vec![],
            substitutes: vec![],
            mpn: mpn.map(str::to_string),
            lcsc_pn: lcsc.map(str::to_string),
            pins: vec![],
            required_decoupling: vec![],
            kicad_symbol: None,
            kicad_footprint: None,
            footprint_dimensions: None,
            operating_conditions: None,
            provenance: None,
            spice: None,
        }
    }

    fn identity_test_board(parts: Vec<(synth_registry::Part, &str)>) -> Board {
        use synth_diagnostics::Span;
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: parts
                .into_iter()
                .enumerate()
                .map(|(i, (part, refdes))| Component {
                    id: ComponentId(i as u32),
                    refdes: refdes.into(),
                    kind: part.kind.clone(),
                    part: Some(part),
                    value: None,
                    dnp: false,
                    properties: std::collections::BTreeMap::new(),
                    placement_hint: None,
                    escape: None,
                    group: None,
                    sheet: None,
                    source_span: Span::new(0, 0),
                })
                .collect(),
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    #[test]
    fn degenerate_divider_ratio_warns() {
        // mid at ~0.1% of rail — almost certainly swapped or mistyped.
        let board = divider_test_board(Some("1M"), Some("1k"));
        let diags = DividerRatioRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, "W-SYNTH-DIVIDER-001");
    }

    #[test]
    fn balanced_divider_is_clean() {
        let board = divider_test_board(Some("10k"), Some("10k"));
        let diags = DividerRatioRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn undervalued_bulk_cap_warns_power_006() {
        let board = decoupling_test_board(Some("100n"));
        let diags = DecouplingValueRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, "E-SYNTH-POWER-006");
    }

    #[test]
    fn sufficient_bulk_cap_is_clean() {
        let board = decoupling_test_board(Some("22u"));
        let diags = DecouplingValueRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn part_without_identity_warns_supply_002() {
        let board = identity_test_board(vec![(identity_test_part("bme680_env", None, None), "U3")]);
        let diags = SourcingIdentityRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, "W-SYNTH-SUPPLY-002");
    }

    #[test]
    fn malformed_instance_lcsc_errors_supply_003() {
        let mut board = identity_test_board(vec![(
            identity_test_part("r_generic_0603", None, None),
            "R1",
        )]);
        board.components[0]
            .properties
            .insert("lcsc_pn".into(), "110776".into());
        let diags = InstanceLcscFormatRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, "E-SYNTH-SUPPLY-003");
        board.components[0]
            .properties
            .insert("lcsc_pn".into(), "C110776".into());
        assert!(
            InstanceLcscFormatRule
                .check(&board, "test.synth")
                .is_empty()
        );
    }

    #[test]
    fn part_with_mpn_or_lcsc_is_clean() {
        let board = identity_test_board(vec![
            (
                identity_test_part("stm32f103c8", Some("STM32F103C8T6"), Some("C8734")),
                "U2",
            ),
            (
                identity_test_part("ams1117_3v3", Some("AMS1117-3.3"), None),
                "U1",
            ),
        ]);
        let diags = SourcingIdentityRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn unparseable_divider_value_skips_check() {
        let board = divider_test_board(Some("10k"), None);
        let diags = DividerRatioRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn unparseable_cap_value_skips_power_006() {
        for cap_value in [None, Some("4k7")] {
            let board = decoupling_test_board(cap_value);
            let diags = DecouplingValueRule.check(&board, "test.synth");
            assert!(diags.is_empty(), "{cap_value:?}: {diags:?}");
        }
    }

    #[test]
    fn generic_passives_are_exempt_from_identity() {
        let board = identity_test_board(vec![
            (identity_test_part("r_generic_0603", None, None), "R1"),
            (identity_test_part("c_generic_0805", None, None), "C1"),
        ]);
        let diags = SourcingIdentityRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    fn value_test_board(part_id: &str, kind: &str, value: Option<&str>) -> Board {
        use synth_diagnostics::Span;
        use synth_ir::{Net, NetEndpoint, NetId};
        let ep = |c: u32, p: u32| NetEndpoint {
            component: ComponentId(c),
            pin: PinId(p),
            source_span: Span::new(0, 0),
        };
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![Component {
                id: ComponentId(0),
                refdes: "R1".into(),
                kind: kind.into(),
                part: Some(part(
                    part_id,
                    kind,
                    vec![
                        pin("p1", ElectricalType::Passive),
                        pin("p2", ElectricalType::Passive),
                    ],
                )),
                value: value.map(str::to_string),
                dnp: false,
                properties: std::collections::BTreeMap::new(),
                placement_hint: None,
                escape: None,
                group: None,
                sheet: None,
                source_span: Span::new(0, 0),
            }],
            nets: vec![Net {
                id: NetId(0),
                name: "n".into(),
                auto_named: false,
                endpoints: vec![ep(0, 0), ep(0, 1)],
                netclass: None,
                voltage: None,
            }],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    #[test]
    fn valueless_generic_resistor_errors_with_fix() {
        let board = value_test_board("r_generic_0603", "resistor", None);
        let diags = GenericPassiveValueRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        assert_eq!(diags[0].code, "E-SYNTH-VALUE-001");
        assert_eq!(diags[0].severity, Severity::Error);
        assert_eq!(diags[0].suggested_fixes.len(), 1, "{diags:?}");
        match &diags[0].suggested_fixes[0].kind {
            PatchKind::InsertAt { text, .. } => assert_eq!(text, " value \"10k\""),
            other => panic!("expected InsertAt fix, got {other:?}"),
        }
    }

    #[test]
    fn valued_generic_is_clean() {
        for (id, kind, value) in [
            ("r_generic_0603", "resistor", Some("10k")),
            ("c_generic_0805", "capacitor", Some("100nF")),
            ("l_generic_0603", "inductor", Some("10uH")),
        ] {
            let board = value_test_board(id, kind, value);
            let diags = GenericPassiveValueRule.check(&board, "test.synth");
            assert!(diags.is_empty(), "{id}: {diags:?}");
        }
    }

    #[test]
    fn concrete_part_without_value_is_clean() {
        let board = value_test_board("bme680_env", "sensor", None);
        let diags = GenericPassiveValueRule.check(&board, "test.synth");
        assert!(diags.is_empty(), "{diags:?}");
    }

    #[test]
    fn decoupling_cap_infers_manifest_value() {
        let mut board = decoupling_test_board(None);
        // The shared fixture uses part id "c"; make it generic so the
        // rule fires, then expect the regulator's manifest value.
        if let Some(cap) = board.components.iter_mut().find(|c| c.refdes == "C1") {
            cap.part = Some(part(
                "c_generic_0603",
                "capacitor",
                vec![
                    pin("p1", ElectricalType::Passive),
                    pin("p2", ElectricalType::Passive),
                ],
            ));
        }
        let diags = GenericPassiveValueRule.check(&board, "test.synth");
        assert_eq!(diags.len(), 1, "{diags:?}");
        match &diags[0].suggested_fixes[0].kind {
            PatchKind::InsertAt { text, .. } => assert_eq!(text, " value \"10u\""),
            other => panic!("expected InsertAt fix, got {other:?}"),
        }
    }

    #[test]
    fn unverified_part_emits_warning() {
        use synth_diagnostics::Span;
        use synth_ir::{Board, Component, ComponentId};
        use synth_registry::{
            ElectricalType, Lifecycle, Part, PartId, Pin, PinNumber, Provenance, ProvenanceSource,
        };

        // A board with one component whose resolved part carries an
        // `authored` provenance with no reviewer → must warn.
        let part = Part {
            id: PartId("mystery".into()),
            kind: "ic".into(),
            description: None,
            version: 0,
            lifecycle: Lifecycle::default(),
            signed_by: vec![],
            substitutes: vec![],
            mpn: None,
            lcsc_pn: None,
            pins: vec![Pin {
                name: "p1".into(),
                number: PinNumber("1".into()),
                electrical_type: ElectricalType::Input,
                capabilities: vec![],
                required: false,
                footprint_only: false,
                internal_pull: None,
                joins: None,
                unit: None,
                voltage_max_v: None,
                voltage_min_v: None,
                voltage_nominal_v: None,
                drive: None,
                gate: None,
                pwm: None,
            }],
            required_decoupling: vec![],
            kicad_symbol: None,
            kicad_footprint: None,
            footprint_dimensions: None,
            operating_conditions: None,
            provenance: Some(Provenance {
                source: ProvenanceSource::Authored,
                reviewed_by: None,
                ..Default::default()
            }),
            spice: None,
        };
        let board = Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![Component {
                id: ComponentId(0),
                refdes: "U1".into(),
                kind: "ic".into(),
                part: Some(part),
                value: None,
                dnp: false,
                properties: std::collections::BTreeMap::new(),
                placement_hint: None,
                escape: None,
                group: None,
                sheet: None,
                source_span: Span::new(0, 0),
            }],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        };

        let diags = run_erc(&board, "test.synth");
        let unverified = diags
            .iter()
            .filter(|d| d.code == "W-SYNTH-PART-UNVERIFIED")
            .count();
        assert_eq!(unverified, 1, "exactly one unverified-part warning");
    }

    #[test]
    fn grouped_pin_mentions_group_in_message() {
        use synth_diagnostics::Span;
        use synth_ir::Component;
        use synth_registry::{ElectricalType, Pin};

        let part = part(
            "u",
            "mcu",
            vec![Pin {
                name: "VDD".into(),
                number: PinNumber("1".into()),
                electrical_type: ElectricalType::PowerInput,
                capabilities: vec![],
                required: true,
                footprint_only: false,
                internal_pull: None,
                joins: None,
                unit: None,
                voltage_max_v: None,
                voltage_min_v: None,
                voltage_nominal_v: None,
                drive: None,
                gate: None,
                pwm: None,
            }],
        );
        let board = Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "b".into(),
            layers: 2,
            manufacturer: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            revision: None,
            components: vec![Component {
                id: ComponentId(0),
                refdes: "U1".into(),
                kind: "mcu".into(),
                part: Some(part),
                value: None,
                dnp: false,
                properties: std::collections::BTreeMap::new(),
                placement_hint: None,
                escape: None,
                group: Some("Power".into()),
                sheet: None,
                source_span: Span::new(0, 0),
            }],
            nets: vec![],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        };
        let diags = run_erc(&board, "test.synth");
        let diag = diags
            .iter()
            .find(|d| d.code == "E-SYNTH-CONNECT-001")
            .expect("floating required pin must error");
        for field in [&diag.expected, &diag.found] {
            let text = field.as_deref().unwrap_or("");
            assert!(
                text.contains("(group \"Power\")"),
                "group must appear in the message, got: {text}"
            );
        }
    }
}
