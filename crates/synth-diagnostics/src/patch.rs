// SPDX-License-Identifier: Apache-2.0

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::advisor::PatchConsequencePreview;
use crate::diagnostic::Diagnostic;
use crate::location::Span;

/// A machine-applicable patch primitive.
///
/// Every diagnostic carries zero or more `Patch` entries in its
/// `suggested_fixes`. Patches are total functions: applying a `Patch` to
/// the original source bytes either produces new bytes or returns
/// `PatchError::Conflict`. They never panic.
///
/// Patch primitives are tagged on `kind` for forward compatibility; new
/// variants are added in minor schema bumps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Patch {
    /// Confidence score in `[0.0, 1.0]`. Agents typically apply the
    /// highest-confidence patch first.
    pub confidence: f32,

    /// Free-form human-readable rationale. Optional; agents may ignore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,

    /// Predicted downstream diagnostic consequences of applying this patch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_consequence_preview: Option<PatchConsequencePreview>,

    #[serde(flatten)]
    pub kind: PatchKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PatchKind {
    /// Replace the bytes in `range` with `replacement`.
    ReplaceRange { range: Span, replacement: String },

    /// Insert `text` at the byte offset `at`.
    InsertAt { at: u32, text: String },

    /// Delete the bytes in `range`.
    DeleteRange { range: Span },

    /// Insert a new statement (semantic, not textual) at the
    /// appropriate scope. The host re-renders the source.
    AddStatement {
        /// Identifier of the enclosing scope (e.g., a board name or module
        /// name). Empty string means the top-level scope.
        scope: String,
        statement: String,
    },

    /// Remove a statement identified by `id`.
    RemoveStatement { id: String },

    /// Quantitative numeric update solved via SMT solver.
    SolveSmt {
        constraint: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_range: Option<Span>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement_template: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PatchError {
    #[error("patch conflicts with source at byte {at}: {reason}")]
    Conflict { at: u32, reason: String },

    #[error("patch range out of bounds: {start}..{end} (source len {len})")]
    OutOfBounds { start: u32, end: u32, len: u32 },

    #[error("patch primitive {0:?} not yet implemented")]
    Unsupported(String),
}

fn format_smt_value(val: f64) -> String {
    if val.fract() == 0.0 {
        format!("{val:.0}")
    } else {
        format!("{val}")
    }
}

/// Reject a range that cannot be sliced out of `source`: out of bounds,
/// reversed, or ending inside a UTF-8 character. Slicing a `str` at such
/// an offset would panic.
fn check_range(source: &str, start: u32, end: u32) -> Result<(), PatchError> {
    let len = source.len() as u32;
    if end > len {
        return Err(PatchError::OutOfBounds { start, end, len });
    }
    if start > end {
        return Err(PatchError::Conflict {
            at: start,
            reason: format!("range start {start} is after its end {end}"),
        });
    }
    for at in [start, end] {
        if !source.is_char_boundary(at as usize) {
            return Err(PatchError::Conflict {
                at,
                reason: "byte offset splits a UTF-8 character".into(),
            });
        }
    }
    Ok(())
}

impl Patch {
    /// Apply a single textual patch to the given source bytes.
    pub fn apply(&self, source: &str) -> Result<String, PatchError> {
        match &self.kind {
            PatchKind::ReplaceRange { range, replacement } => {
                check_range(source, range.byte_start, range.byte_end)?;
                let mut out = String::with_capacity(source.len() + replacement.len());
                out.push_str(&source[..range.byte_start as usize]);
                out.push_str(replacement);
                out.push_str(&source[range.byte_end as usize..]);
                Ok(out)
            }
            PatchKind::InsertAt { at, text } => {
                check_range(source, *at, *at)?;
                let mut out = String::with_capacity(source.len() + text.len());
                out.push_str(&source[..*at as usize]);
                out.push_str(text);
                out.push_str(&source[*at as usize..]);
                Ok(out)
            }
            PatchKind::DeleteRange { range } => {
                check_range(source, range.byte_start, range.byte_end)?;
                let mut out = String::with_capacity(source.len() - range.len() as usize);
                out.push_str(&source[..range.byte_start as usize]);
                out.push_str(&source[range.byte_end as usize..]);
                Ok(out)
            }
            PatchKind::SolveSmt {
                constraint,
                target_range,
                replacement_template,
            } => {
                let value =
                    synth_smt::solve_minimum(constraint).ok_or_else(|| PatchError::Conflict {
                        at: 0,
                        reason: format!("SMT constraint unsatisfiable: {constraint}"),
                    })?;
                let val_str = format_smt_value(value);
                if let Some(range) = target_range {
                    check_range(source, range.byte_start, range.byte_end)?;
                    let replacement = if let Some(tmpl) = replacement_template {
                        tmpl.replace("{}", &val_str)
                    } else {
                        val_str
                    };
                    let mut out = String::with_capacity(source.len() + replacement.len());
                    out.push_str(&source[..range.byte_start as usize]);
                    out.push_str(&replacement);
                    out.push_str(&source[range.byte_end as usize..]);
                    Ok(out)
                } else if source.is_empty() {
                    Ok(val_str)
                } else {
                    Err(PatchError::Unsupported(format!(
                        "SolveSmt patch for constraint '{constraint}' lacks target_range"
                    )))
                }
            }
            PatchKind::AddStatement { .. } | PatchKind::RemoveStatement { .. } => {
                Err(PatchError::Unsupported(format!(
                    "Patch kind {:?} not directly supported by Patch::apply",
                    self.kind
                )))
            }
        }
    }
}

/// Helper to apply an SMT-solved patch to source text.
pub fn apply_smt_patch(
    current: &str,
    diag: &Diagnostic,
    patch: &Patch,
    constraint: &str,
) -> Result<String, PatchError> {
    if matches!(
        &patch.kind,
        PatchKind::SolveSmt {
            target_range: Some(_),
            ..
        }
    ) {
        return patch.apply(current);
    }

    let solved_val = synth_smt::solve_minimum(constraint).ok_or_else(|| PatchError::Conflict {
        at: 0,
        reason: format!("SMT constraint unsatisfiable: {constraint}"),
    })?;
    let solved_str = format_smt_value(solved_val);

    if let Some(rr_patch) = diag
        .suggested_fixes
        .iter()
        .find(|p| matches!(p.kind, PatchKind::ReplaceRange { .. }))
    {
        return rr_patch.apply(current);
    }

    if let Some(loc) = &diag.location {
        let insert_patch = Patch {
            confidence: patch.confidence,
            rationale: patch.rationale.clone(),
            patch_consequence_preview: None,
            kind: PatchKind::InsertAt {
                at: loc.span.byte_end,
                text: format!("  // SMT solved constraint {constraint}: {solved_str}\n"),
            },
        };
        return insert_patch.apply(current);
    }

    Err(PatchError::Unsupported(format!(
        "No location for SMT patch {constraint}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(kind: PatchKind) -> Patch {
        Patch {
            confidence: 1.0,
            rationale: None,
            patch_consequence_preview: None,
            kind,
        }
    }

    #[test]
    fn replace_range_basic() {
        let src = "connect U1.spi0 -> U2.mosi";
        let patch = p(PatchKind::ReplaceRange {
            range: Span::new(11, 15),
            replacement: "uart0".into(),
        });
        let out = patch.apply(src).unwrap();
        assert_eq!(out, "connect U1.uart0 -> U2.mosi");
    }

    #[test]
    fn replace_range_at_eof() {
        let src = "abc";
        let patch = p(PatchKind::ReplaceRange {
            range: Span::new(3, 3),
            replacement: "def".into(),
        });
        assert_eq!(patch.apply(src).unwrap(), "abcdef");
    }

    #[test]
    fn insert_at_basic() {
        let src = "board \"a\" {}";
        let patch = p(PatchKind::InsertAt {
            at: 11,
            text: "\n  layers 4\n".into(),
        });
        let out = patch.apply(src).unwrap();
        assert_eq!(out, "board \"a\" {\n  layers 4\n}");
    }

    #[test]
    fn delete_range_basic() {
        let src = "component U1: foo \"bar\"";
        let patch = p(PatchKind::DeleteRange {
            range: Span::new(13, 23),
        });
        assert_eq!(patch.apply(src).unwrap(), "component U1:");
    }

    #[test]
    fn out_of_bounds_replace() {
        let src = "abc";
        let patch = p(PatchKind::ReplaceRange {
            range: Span::new(2, 99),
            replacement: "x".into(),
        });
        assert!(matches!(
            patch.apply(src),
            Err(PatchError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn out_of_bounds_insert() {
        let src = "abc";
        let patch = p(PatchKind::InsertAt {
            at: 99,
            text: "x".into(),
        });
        assert!(matches!(
            patch.apply(src),
            Err(PatchError::OutOfBounds { .. })
        ));
    }

    #[test]
    fn semantic_patches_unsupported_here() {
        let patch = p(PatchKind::AddStatement {
            scope: String::new(),
            statement: "layers 4".into(),
        });
        assert!(matches!(patch.apply(""), Err(PatchError::Unsupported(_))));
    }

    #[test]
    fn solve_smt_patch_basic() {
        let patch = p(PatchKind::SolveSmt {
            constraint: "(assert (= impedance 90))".into(),
            target_range: None,
            replacement_template: None,
        });
        assert_eq!(patch.apply("").unwrap(), "90");
    }

    #[test]
    fn solve_smt_patch_with_target_range() {
        let patch = p(PatchKind::SolveSmt {
            constraint: "(assert (= impedance 90))".into(),
            target_range: Some(Span::new(0, 11)),
            replacement_template: Some("impedance {}ohm".into()),
        });
        let src = "impedance 0";
        assert_eq!(patch.apply(src).unwrap(), "impedance 90ohm");
    }

    #[test]
    fn range_inside_a_character_is_a_conflict_not_a_panic() {
        // U+FEFF is three bytes: every split point inside it is invalid.
        let src = "\u{feff}board \"b\" {}";
        for range in [Span::new(0, 1), Span::new(1, 2), Span::new(2, 3)] {
            let patch = p(PatchKind::DeleteRange { range });
            assert!(
                matches!(patch.apply(src), Err(PatchError::Conflict { .. })),
                "delete {range:?}"
            );
            let patch = p(PatchKind::ReplaceRange {
                range,
                replacement: "x".into(),
            });
            assert!(
                matches!(patch.apply(src), Err(PatchError::Conflict { .. })),
                "replace {range:?}"
            );
        }
        for at in [1, 2] {
            let patch = p(PatchKind::InsertAt {
                at,
                text: "x".into(),
            });
            assert!(
                matches!(patch.apply(src), Err(PatchError::Conflict { .. })),
                "insert at {at}"
            );
        }
        let patch = p(PatchKind::SolveSmt {
            constraint: "(assert (= impedance 90))".into(),
            target_range: Some(Span::new(1, 2)),
            replacement_template: None,
        });
        assert!(matches!(patch.apply(src), Err(PatchError::Conflict { .. })));
    }

    #[test]
    fn whole_character_range_applies() {
        let src = "\u{feff}board \"b\" {}";
        let patch = p(PatchKind::DeleteRange {
            range: Span::new(0, 3),
        });
        assert_eq!(patch.apply(src).unwrap(), "board \"b\" {}");
    }

    #[test]
    fn byte_offsets_after_a_multibyte_character_land_on_the_right_bytes() {
        let src = "revision \"\u{3a9}v1\"\nlayers 4\n";
        let at = (src.find("layers 4").unwrap() + "layers ".len()) as u32;
        let patch = p(PatchKind::ReplaceRange {
            range: Span::new(at, at + 1),
            replacement: "2".into(),
        });
        assert_eq!(
            patch.apply(src).unwrap(),
            "revision \"\u{3a9}v1\"\nlayers 2\n"
        );
    }

    #[test]
    fn reversed_range_is_a_conflict() {
        let patch = p(PatchKind::ReplaceRange {
            // A span from JSON, not `Span::new`: deserialisation skips the
            // ordering assertion.
            range: Span {
                byte_start: 2,
                byte_end: 1,
            },
            replacement: "x".into(),
        });
        assert!(matches!(
            patch.apply("abc"),
            Err(PatchError::Conflict { .. })
        ));
    }

    #[test]
    fn patch_json_tagged_on_kind() {
        let patch = p(PatchKind::ReplaceRange {
            range: Span::new(0, 1),
            replacement: "x".into(),
        });
        let v = serde_json::to_value(&patch).unwrap();
        assert_eq!(v["kind"], "replace_range");
        assert_eq!(v["confidence"], 1.0);
        let back: Patch = serde_json::from_value(v).unwrap();
        assert_eq!(patch, back);
    }
}

/// Give every part a batch of fixes adds a reference designator that neither
/// the source nor an earlier fix of the batch already holds.
///
/// Each rule picks the next free name against the board it checked, so two
/// fixes applied in one pass both added `R15` (a pull-up and a debounce
/// pull-up), and the patched board was refused as E-SYNTH-NAME-001. A part a
/// fix adds is named only in that fix's own text, so renaming it there, every
/// whole-word use, keeps the fix's wiring on the part it added.
pub fn rename_colliding_parts<'a>(source: &str, patches: impl IntoIterator<Item = &'a mut Patch>) {
    let mut taken: Vec<String> = declared_parts(source);
    for patch in patches {
        let text = match &mut patch.kind {
            PatchKind::InsertAt { text, .. } => text,
            PatchKind::ReplaceRange { replacement, .. } => replacement,
            _ => continue,
        };
        for name in declared_parts(text) {
            if !taken.contains(&name) {
                taken.push(name);
                continue;
            }
            let prefix: String = name.chars().take_while(|c| !c.is_ascii_digit()).collect();
            let highest = taken
                .iter()
                .filter_map(|t| t.strip_prefix(prefix.as_str())?.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            let fresh = format!("{prefix}{}", highest + 1);
            *text = replace_word(text, &name, &fresh);
            taken.push(fresh);
        }
    }
}

/// The names `component NAME:` declares in `text`.
fn declared_parts(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("component") {
        let before_ok = rest[..i].chars().next_back().is_none_or(|c| !is_word(c));
        let after = &rest[i + "component".len()..];
        rest = after;
        if !before_ok || !after.starts_with(char::is_whitespace) {
            continue;
        }
        let trimmed = after.trim_start();
        let name: String = trimmed.chars().take_while(|c| is_word(*c)).collect();
        if !name.is_empty() && trimmed[name.len()..].trim_start().starts_with(':') {
            out.push(name);
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `text` with every whole-word `from` replaced by `to`.
fn replace_word(text: &str, from: &str, to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(from) {
        let before_ok = rest[..i].chars().next_back().is_none_or(|c| !is_word(c));
        let after_ok = rest[i + from.len()..]
            .chars()
            .next()
            .is_none_or(|c| !is_word(c));
        out.push_str(&rest[..i]);
        out.push_str(if before_ok && after_ok { to } else { from });
        rest = &rest[i + from.len()..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    fn insert(text: &str) -> Patch {
        Patch {
            confidence: 0.9,
            rationale: None,
            patch_consequence_preview: None,
            kind: PatchKind::InsertAt {
                at: 0,
                text: text.into(),
            },
        }
    }

    fn text(p: &Patch) -> &str {
        match &p.kind {
            PatchKind::InsertAt { text, .. } => text,
            _ => unreachable!(),
        }
    }

    #[test]
    fn two_fixes_that_add_one_name_get_two() {
        let source = "board \"b\" {\n  component R14: resistor \"r\"\n  component U1: mcu \"m\"\n}";
        let mut patches = [
            insert(
                "\n  component R15: resistor \"r\" value \"10k\"\n  connect U1.io9 -> R15.p1\n  connect R15.p2 -> U1.vdd",
            ),
            insert(
                "\n  component R15: resistor \"r\" value \"10k\"\n  connect U1.io8 -> R15.p1\n  connect R15.p2 -> U1.vdd",
            ),
        ];
        rename_colliding_parts(source, patches.iter_mut());
        assert!(text(&patches[0]).contains("component R15:"));
        assert_eq!(
            text(&patches[1]),
            "\n  component R16: resistor \"r\" value \"10k\"\n  connect U1.io8 -> R16.p1\n  connect R16.p2 -> U1.vdd"
        );
    }

    #[test]
    fn a_name_the_source_holds_is_renamed_and_a_longer_name_is_left() {
        let source = "component C1: capacitor \"c\"\ncomponent C12: capacitor \"c\"";
        let mut patches = [insert(
            "component C1: capacitor \"c\"\nconnect C1.p1 -> C12.p2\nconnect C1.p2 -> C10.p1",
        )];
        rename_colliding_parts(source, patches.iter_mut());
        assert_eq!(
            text(&patches[0]),
            "component C13: capacitor \"c\"\nconnect C13.p1 -> C12.p2\nconnect C13.p2 -> C10.p1"
        );
    }
}
