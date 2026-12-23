// SPDX-License-Identifier: Apache-2.0

//! Sidecar layout persistence.
//!
//! Allows manual component overrides from human design tuning or agents to
//! persist to disk adjacent to `.synth` source files.
//! Version 2 supports provenance (`source: "human_drag" | "agent"`) and priority.
//!
//! # Two namespaces, one schema
//!
//! A component's position is a *different number* depending on what it is
//! a position on, so the overrides cannot be shared between the two
//! consumers:
//!
//! | | coordinates | consumer | canonical file |
//! |---|---|---|---|
//! | [`SidecarKind::Schematic`] | sheet mm, page-local | [`crate::layout_with_sidecar`] | `<design>.schematic.layout.toml` |
//! | [`SidecarKind::Placement`] | board mm | `synth_place::place_with_sidecar` | `<design>.placement.layout.toml` |
//!
//! Both files use the same [`SidecarLayout`] schema — that is the point of
//! the split being by *file*, not by format.
//!
//! Feeding one file to both consumers was a live bug: the placement sidecar
//! was auto-discovered for the schematic too, so board-millimetre overrides
//! were applied to the sheet. A part at board `x = 63.5 mm` landed hundreds
//! of millimetres off its schematic group, which overflowed the page and
//! split the sheet into one near-empty page per group — the exported PDF no
//! longer matched the rendered preview. See [`SidecarKind::resolve`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use synth_ir::ComponentId;

use crate::{Layout, Rotation};

pub const SIDECAR_SCHEMA_VERSION: u32 = 2;

/// Which coordinate space a sidecar's overrides are expressed in.
///
/// Both variants parse the same [`SidecarLayout`] file format; they differ
/// only in which file they look for and which consumer applies it, which is
/// what keeps the two sets of numbers apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarKind {
    /// Sheet-local millimetres on the schematic sheet. Carries
    /// `fit_sheet` and `forced_net_labels`, both schematic-only concepts.
    Schematic,
    /// Board millimetres on the PCB, from `synth_place`.
    Placement,
}

impl SidecarKind {
    /// The canonical filename suffix appended to a `.synth` design's own
    /// filename, e.g. `board.synth` → `board.schematic.layout.toml`.
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Schematic => ".schematic.layout.toml",
            Self::Placement => ".placement.layout.toml",
        }
    }

    /// The deprecated pre-split filename. One file served both consumers,
    /// which is the bug this module documents.
    const LEGACY_SUFFIX: &'static str = ".layout.toml";

    /// The canonical path for this kind, replacing the design's extension
    /// rather than appending to it.
    ///
    /// `board.synth` → `board.schematic.layout.toml`, not
    /// `board.synth.schematic.layout.toml`: `.synth` is the source's
    /// extension, and repeating it reads like a typo. This is also the path
    /// new overrides are *written* to — writers must never target
    /// [`Self::legacy_path`], or the entries would be re-interpreted in the
    /// other coordinate space.
    pub fn canonical_path(self, design: &Path) -> Option<PathBuf> {
        let stem = design.file_stem()?.to_string_lossy();
        let stem = if stem.is_empty() {
            design.file_name()?.to_string_lossy()
        } else {
            stem
        };
        Some(design.with_file_name(format!("{stem}{}", self.suffix())))
    }

    /// The deprecated shared path, whether or not it exists.
    ///
    /// Keeps its historical form — appended to the *full* filename, so
    /// `board.synth` → `board.synth.layout.toml`. Renaming it would strand
    /// every pre-split sidecar where it is, silently dropping overrides.
    pub fn legacy_path(design: &Path) -> Option<PathBuf> {
        let name = design.file_name()?.to_string_lossy();
        Some(design.with_file_name(format!("{name}{}", Self::LEGACY_SUFFIX)))
    }

    /// Resolve the sidecar to read for this kind, or `None` when the design
    /// has no persisted overrides.
    ///
    /// [`Self::Placement`] still falls back to the deprecated shared file, so
    /// a board whose footprints were dragged before the split keeps its
    /// positions. Placement is the fallback's correct home: the placement
    /// sidecar is what `synth_place_with_hints`, `synth_route`, and
    /// `synth_drc_report` always documented.
    ///
    /// [`Self::Schematic`] deliberately does **not** fall back. Reading the
    /// legacy file here is precisely the coordinate-space bug, and it fails
    /// silently and badly (board millimetres on the sheet, page overflow,
    /// spurious multi-sheet split), so a legacy file is reported instead —
    /// see [`Self::legacy_needs_migration`].
    pub fn resolve(self, design: &Path) -> Option<PathBuf> {
        let canonical = self.canonical_path(design).filter(|p| p.exists());
        match self {
            Self::Schematic => canonical,
            Self::Placement => {
                canonical.or_else(|| Self::legacy_path(design).filter(|p| p.exists()))
            }
        }
    }

    /// Whether a deprecated shared sidecar exists that the schematic will
    /// not read on its own.
    ///
    /// [`Self::Schematic`] returns `true` whenever one exists *and carries
    /// component overrides*, because that is exactly when schematic positions
    /// may be sitting in a file the schematic will never load. Nothing in the
    /// file records which coordinate space its numbers are in — that
    /// ambiguity is the whole reason for the split — so the only safe action
    /// is to ask the user to split the file. An empty legacy file (a
    /// placeholder that was never written) is not worth reporting.
    pub fn legacy_needs_migration(self, design: &Path) -> bool {
        self == Self::Schematic
            && Self::legacy_path(design).is_some_and(|p| {
                matches!(
                    SidecarLayout::load_from_file(&p),
                    Ok(Some(s)) if !s.components.is_empty()
                )
            })
    }

    /// Resolve from a design path held as a string, which is how the MCP
    /// layer carries `file_path`.
    pub fn resolve_str(self, design: &str) -> Option<PathBuf> {
        self.resolve(Path::new(design))
    }

    /// Canonical path from a design path held as a string.
    pub fn canonical_path_str(self, design: &str) -> Option<PathBuf> {
        self.canonical_path(Path::new(design))
    }

    /// Deprecated shared path from a design path held as a string.
    pub fn legacy_path_str(self, design: &str) -> Option<PathBuf> {
        Self::legacy_path(Path::new(design))
    }

    /// A user-facing migration hint for [`Self::legacy_needs_migration`].
    ///
    /// Advisory, not an error: the legacy file keeps working for placement,
    /// which is what most designs used it for. It is reported because any
    /// schematic positions in it are being dropped, and the file cannot be
    /// read as a schematic sidecar without guessing.
    ///
    /// # Panics
    ///
    /// Never: every `expect` is guarded by [`Self::legacy_needs_migration`],
    /// which itself returns `false` for a design with no file name.
    pub fn migration_notice(self, design: &Path) -> Option<String> {
        if !self.legacy_needs_migration(design) {
            return None;
        }
        let legacy = Self::legacy_path(design).expect("checked by legacy_needs_migration");
        let schematic = self.canonical_path(design).expect("design has a file name");
        let placement = SidecarKind::Placement
            .canonical_path(design)
            .expect("design has a file name");
        Some(format!(
            "{} is a pre-split sidecar. It is still read for PCB placement, but the \
             schematic ignores it: nothing in the file says whether its coordinates are \
             board mm or sheet mm, so applying them to the sheet is not safe. Rename it \
             to {}, or split its entries between {} (sheet mm) and {} (board mm).",
            legacy.display(),
            placement.display(),
            schematic.display(),
            placement.display(),
        ))
    }
}

fn default_schema_version() -> u32 {
    SIDECAR_SCHEMA_VERSION
}

fn default_source() -> OverrideSource {
    OverrideSource::HumanDrag
}

fn default_priority() -> OverridePriority {
    OverridePriority::Soft
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SidecarLayout {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub components: HashMap<String, SidecarPlacement>,
    #[serde(default)]
    pub forced_net_labels: Vec<ForcedNetLabel>,
    /// Silkscreen reference labels, by designator. Only the PCB export reads
    /// these, so they belong in `<design>.placement.layout.toml`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub labels: HashMap<String, SidecarLabel>,
    /// Vias the design fixes by hand, such as a thermal array under an
    /// exposed pad. The PCB export writes them before routing, so the router
    /// sees them as existing copper of their net.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vias: Vec<SidecarVia>,
    /// Explicit closed board outline in board millimetres, in path order.
    ///
    /// Empty keeps the placer's fitted rectangle. A non-empty list replaces
    /// the rectangle in the exported Edge.Cuts, so a notch or other
    /// non-rectangular outline is part of the design source and is reproduced
    /// by a normal export.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline: Vec<SidecarPoint>,
    /// Force the sheet to the smallest size that fits the drawing, with the
    /// drawing centred on it.
    /// Applied *after* the auto-layout, because the pipeline re-derives
    /// `sheet_size` from scratch (`grow_sheet_to_fit`) and would otherwise
    /// discard a persisted fit.
    #[serde(default)]
    pub fit_sheet: bool,
    /// Take every pinned part exactly where this placement sidecar puts it.
    ///
    /// Off by default. When on and every part has an absolute entry, the
    /// export runs no placer, no legalisation and no outline fit: rotating or
    /// moving one part leaves all the others where they were. Overlaps and
    /// parts past the outline are warnings (`W-SYNTH-PLACE-010`, `-011`), not
    /// repairs. Without an `[[outline]]` (or a declared one) the outline is
    /// fitted once round the parts as given; set `[[outline]]` to freeze it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keep_placement: bool,
    /// Components whose table, as loaded from a file, leaves out its `x`, `y`
    /// or `rotation`: serde reads each omitted field as 0, which is not a
    /// position the author gave. Filled by [`SidecarLayout::load_from_file`],
    /// never written back.
    #[serde(skip)]
    pub unpinned: Vec<String>,
}

/// One vertex of an explicit board outline, in board millimetres.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct SidecarPoint {
    pub x: f64,
    pub y: f64,
}

/// The layout model only has quarter turns, so the sidecar stores the same
/// 0/90/180/270 numbers as the schema.
mod rotation_degrees {
    use super::Rotation;
    use serde::{Deserialize, Deserializer, Serializer};

    #[allow(clippy::trivially_copy_pass_by_ref)] // serde's `with` contract takes &T
    pub fn serialize<S: Serializer>(rotation: &Rotation, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(rotation.degrees())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Rotation, D::Error> {
        let degrees = u32::deserialize(deserializer)?;
        Rotation::from_degrees(degrees).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unsupported rotation {degrees}°; supported rotations are 0, 90, 180, 270 degrees"
            ))
        })
    }
}

/// A sidecar file whose contents Synth cannot honour as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarError {
    /// A placement requested an angle the layout model cannot express.
    UnsupportedRotation {
        path: PathBuf,
        refdes: String,
        rotation: String,
    },
}

impl std::fmt::Display for SidecarError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedRotation {
                path,
                refdes,
                rotation,
            } => write!(
                f,
                "E-SYNTH-SIDECAR-001: sidecar `{}` sets rotation {rotation} for `{refdes}`; \
                 supported rotations are 0, 90, 180, 270 degrees",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SidecarError {}

/// Reject unsupported component rotations before the typed parse, so the
/// diagnostic can name the component and not just the TOML line.
fn validate_component_rotations(path: &Path, value: &toml::Value) -> Result<(), SidecarError> {
    let Some(components) = value.get("components").and_then(toml::Value::as_table) else {
        return Ok(());
    };
    for (refdes, entry) in components {
        let Some(rotation) = entry.as_table().and_then(|table| table.get("rotation")) else {
            continue;
        };
        let valid = rotation
            .as_integer()
            .and_then(|degrees| u32::try_from(degrees).ok())
            .and_then(Rotation::from_degrees)
            .is_some();
        if !valid {
            return Err(SidecarError::UnsupportedRotation {
                path: path.to_path_buf(),
                refdes: refdes.clone(),
                rotation: match rotation {
                    toml::Value::Integer(n) => n.to_string(),
                    toml::Value::String(s) => format!("{s:?}"),
                    other => other.to_string(),
                },
            });
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SidecarPlacement {
    /// Position in the file's own space: sheet millimetres in a schematic
    /// sidecar; in a placement sidecar, board millimetres at the footprint
    /// origin, the `(at x y)` the exported board carries, not the placer's
    /// courtyard centre.
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default, with = "rotation_degrees")]
    pub rotation: Rotation,
    /// Sheet the dragged component was on (§P26 multi-sheet).
    /// Coordinates are sheet-local: when set and the component has
    /// since moved to another sheet, the override is stale and is
    /// skipped rather than misplacing the part. Unset (legacy files)
    /// applies sheet-blind as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
    #[serde(default = "default_source")]
    pub source: OverrideSource,
    #[serde(default = "default_priority")]
    pub priority: OverridePriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    /// Optional anchor. When set, position is anchor center plus dx/dy in mm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relative_to: Option<String>,
    #[serde(default)]
    pub dx: f64,
    #[serde(default)]
    pub dy: f64,
    /// The board side a footprint goes on, `"top"` (the default) or
    /// `"bottom"`. Only a placement sidecar reads it, and only for a
    /// single-pad footprint on its origin (a test point): the exporter
    /// mirrors the footprint and moves it to the `B.` layers. The placer
    /// warns about any other value and keeps the part on top; a strict type
    /// here would make one misspelt side drop the whole sidecar, because
    /// [`SidecarLayout::load_from_file`] reads a parse error as no file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
}

/// A design's say over one part's silkscreen reference label.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SidecarLabel {
    /// Label centre relative to the part's courtyard centre, in board
    /// millimetres and board axes. Unset leaves the position to the placer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dx: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dy: Option<f64>,
    /// Text angle in degrees; 0 reads left to right.
    #[serde(default)]
    pub angle: f64,
    /// Hide (or, with `false`, show) the label, overriding the part file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hide: Option<bool>,
    /// `hard` uses the offset as given; `soft` tries it first and falls back
    /// to the automatic choice if it would collide.
    #[serde(default = "default_priority")]
    pub priority: OverridePriority,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverrideSource {
    Agent,
    HumanDrag,
    /// Written by the KiCad import: the positions are the board's own, not a
    /// hand edit, and the placer keeps them exactly.
    Imported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverridePriority {
    Soft,
    Hard,
}

/// A via placed by hand, in board millimetres, on a named net.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SidecarVia {
    pub x: f64,
    pub y: f64,
    pub net: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForcedNetLabel {
    pub net: String,
    pub source: OverrideSource,
}

/// True when `path` is a schematic sidecar that pins at least one component.
///
/// A sidecar with only a page fit or forced labels leaves the layout free to
/// re-pack; one with component positions is a drawing the author arranged by
/// hand, so the multi-sheet split must keep it as it is.
pub fn has_component_overrides(path: Option<&Path>) -> bool {
    path.and_then(|path| SidecarLayout::load_from_file(path).ok().flatten())
        .is_some_and(|sidecar| !sidecar.components.is_empty())
}

/// The components, sorted, whose table lacks `x`, `y` or `rotation`.
fn components_without_absolute_pose(value: &toml::Value) -> Vec<String> {
    let mut names: Vec<String> = value
        .get("components")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter(|(_, table)| {
            ["x", "y", "rotation"]
                .iter()
                .any(|key| table.get(key).is_none())
        })
        .map(|(name, _)| name.clone())
        .collect();
    names.sort();
    names
}

impl SidecarLayout {
    /// Load a sidecar, refusing rotations the layout model cannot express.
    ///
    /// An absent or unreadable/malformed file is `Ok(None)`, matching the
    /// optional-file contract. `Err` is reserved for a parsed sidecar that
    /// asks for something unsupported, which callers must not ignore.
    pub fn load_from_file(path: &Path) -> Result<Option<Self>, SidecarError> {
        let Some(content) = std::fs::read_to_string(path).ok() else {
            return Ok(None);
        };
        let Some(value) = toml::from_str::<toml::Value>(&content).ok() else {
            return Ok(None);
        };
        validate_component_rotations(path, &value)?;
        let mut sidecar: Self = match value.clone().try_into() {
            Ok(sidecar) => sidecar,
            Err(_) => return Ok(None),
        };
        sidecar.unpinned = components_without_absolute_pose(&value);
        Ok(Some(sidecar))
    }

    /// Whether `keep_placement` is in force: asked for, and every component
    /// table carries an explicit `x`, `y` and `rotation`. A table that omits
    /// one would be taken at the origin, so the key is ignored instead and
    /// the placer runs as it does without it.
    #[must_use]
    pub fn keeps_placement(&self) -> bool {
        self.keep_placement && self.unpinned.is_empty()
    }

    /// Whether `keep_placement` decides where this board's parts go:
    /// [`Self::keeps_placement`], and every part has a table of its own with
    /// no `relative_to`. Otherwise the placer runs.
    #[must_use]
    pub fn keeps_placement_of<'a>(&self, refdes: impl IntoIterator<Item = &'a str>) -> bool {
        self.keeps_placement()
            && refdes.into_iter().all(|refdes| {
                self.components
                    .get(refdes)
                    .is_some_and(|placement| placement.relative_to.is_none())
            })
    }
    pub fn save_to_file(&self, path: &Path) -> std::io::Result<()> {
        let content = toml::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, content)
    }

    /// Save with tables in key order, so two runs over the same input write
    /// byte-identical files. `save_to_file` keeps the map's own iteration
    /// order; the import reports on files, so it must be stable.
    ///
    /// Going through `toml::Value` sorts the keys because its table is a
    /// `BTreeMap` while the `preserve_order` feature is off. If that feature
    /// ever turns on, the sorted-order tests fail rather than the output
    /// quietly losing its order.
    pub fn save_to_file_sorted(&self, path: &Path) -> std::io::Result<()> {
        let value = toml::Value::try_from(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let content = toml::to_string_pretty(&value)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        std::fs::write(path, content)
    }

    pub fn merge_override(&mut self, refdes: String, placement: SidecarPlacement) {
        if let Some(existing) = self.components.get(&refdes)
            && existing.source == OverrideSource::HumanDrag
            && placement.source == OverrideSource::Agent
            && existing.priority >= placement.priority
        {
            return;
        }
        self.components.insert(refdes, placement);
    }

    pub fn apply_to_layout(
        &self,
        board: &synth_ir::Board,
        layout: &mut Layout,
        refdes_to_id: &HashMap<String, ComponentId>,
    ) {
        let sheet_of = |refdes: &str| -> Option<&str> {
            let id = refdes_to_id.get(refdes)?;
            board.component(*id)?.sheet.as_deref()
        };
        // Resolve absolute entries first; TOML map order is not significant.
        for (refdes, override_pos) in self
            .components
            .iter()
            .filter(|(_, p)| p.relative_to.is_none())
        {
            // Stale-sheet guard (§P26): coordinates are sheet-local,
            // so an override recorded on another sheet must not move
            // this component.
            if let Some(want) = override_pos.sheet.as_deref()
                && sheet_of(refdes) != Some(want)
            {
                continue;
            }
            if let Some(&comp_id) = refdes_to_id.get(refdes)
                && let Some(placement) = layout.components.iter_mut().find(|p| p.id == comp_id)
            {
                placement.center_mm = (override_pos.x, override_pos.y);
                placement.rotation = override_pos.rotation;
            }
        }

        // Then resolve relative entries. The bounded pass supports chains and
        // leaves cyclic or missing anchors at the automatic placement.
        for _ in 0..self.components.len() {
            let mut changed = false;
            for (refdes, override_pos) in self
                .components
                .iter()
                .filter(|(_, p)| p.relative_to.is_some())
            {
                if let Some(want) = override_pos.sheet.as_deref()
                    && sheet_of(refdes) != Some(want)
                {
                    continue;
                }
                let Some(anchor) = override_pos.relative_to.as_ref() else {
                    continue;
                };
                let Some(&comp_id) = refdes_to_id.get(refdes) else {
                    continue;
                };
                let Some(&anchor_id) = refdes_to_id.get(anchor) else {
                    continue;
                };
                let Some(anchor_center) = layout
                    .components
                    .iter()
                    .find(|p| p.id == anchor_id)
                    .map(|p| p.center_mm)
                else {
                    continue;
                };
                if let Some(placement) = layout.components.iter_mut().find(|p| p.id == comp_id) {
                    let center = (
                        anchor_center.0 + override_pos.dx,
                        anchor_center.1 + override_pos.dy,
                    );
                    if placement.center_mm != center {
                        changed = true;
                    }
                    placement.center_mm = center;
                    placement.rotation = override_pos.rotation;
                }
            }
            if !changed {
                break;
            }
        }
    }
    /// Force every net named in [`Self::forced_net_labels`] to render as
    /// label stubs. Applied *after* routing: `route_and_label` recomputes
    /// wires and labels for the whole board, so a forced label set before it
    /// would be overwritten. Unknown net names are ignored (a stale sidecar
    /// entry after a rename must not fail a layout).
    pub fn apply_forced_labels(&self, board: &synth_ir::Board, layout: &mut Layout) {
        if self.forced_net_labels.is_empty() {
            return;
        }
        let by_name: HashMap<&str, synth_ir::NetId> =
            board.nets.iter().map(|n| (n.name.as_str(), n.id)).collect();
        for forced in &self.forced_net_labels {
            if let Some(&net) = by_name.get(forced.net.as_str()) {
                crate::force_net_label(board, layout, net);
            }
        }
    }

    /// Shrink the sheet to the smallest size that fits the drawing and
    /// centre the drawing on it, when [`Self::fit_sheet`] is set. Applied
    /// after routing/annotation so bounds include wires and text.
    ///
    /// Component overrides in this file stay in the auto-layout's
    /// (un-centred) coordinates: they are overlaid first and the centring
    /// shift moves them together with everything else.
    pub fn apply_sheet_fit(&self, board: &synth_ir::Board, layout: &mut Layout) {
        if !self.fit_sheet {
            return;
        }
        if let Some((min_x, max_x, min_y, max_y)) = crate::drawing_bounds(board, layout) {
            layout.sheet_size = crate::fit_sheet_size_any(min_x, max_x, min_y, max_y);
            crate::centre_on_sheet(board, layout);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_agent_override_does_not_overwrite_human_drag() {
        let mut sidecar = SidecarLayout::default();
        sidecar.merge_override(
            "U1".into(),
            SidecarPlacement {
                layer: None,
                x: 18.0,
                y: 20.0,
                rotation: Rotation::Zero,
                source: OverrideSource::HumanDrag,
                priority: OverridePriority::Hard,
                sheet: None,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
            },
        );
        sidecar.merge_override(
            "U1".into(),
            SidecarPlacement {
                layer: None,
                x: 5.0,
                y: 5.0,
                rotation: Rotation::Zero,
                source: OverrideSource::Agent,
                priority: OverridePriority::Hard,
                sheet: None,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
            },
        );
        assert_eq!(sidecar.components["U1"].x, 18.0);
        assert_eq!(sidecar.components["U1"].source, OverrideSource::HumanDrag);
    }

    #[test]
    fn write_agent_override_allowed_when_no_human_override_exists() {
        let mut sidecar = SidecarLayout::default();
        sidecar.merge_override(
            "C1".into(),
            SidecarPlacement {
                layer: None,
                x: 12.0,
                y: 8.0,
                rotation: Rotation::Zero,
                source: OverrideSource::Agent,
                priority: OverridePriority::Soft,
                sheet: None,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
            },
        );
        assert_eq!(sidecar.components["C1"].x, 12.0);
    }

    #[test]
    fn sidecar_v1_loads_without_error() {
        let toml = r"[components.U1]
x = 18.0
y = 20.0
rotation = 0
";
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        assert_eq!(sidecar.components["U1"].source, OverrideSource::HumanDrag);
    }

    #[test]
    fn unsupported_rotation_does_not_deserialize_as_zero() {
        for degrees in [1, 30, 45, 360, 720] {
            let toml = format!("[components.R1]\nx = 5.0\ny = 5.0\nrotation = {degrees}\n");
            let err = toml::from_str::<SidecarLayout>(&toml)
                .expect_err("a rotation outside 0/90/180/270 must be rejected");
            let message = err.to_string();
            assert!(
                message.contains("0, 90, 180") && message.contains("270"),
                "the error must name the legal rotations: {message}"
            );
        }
    }

    #[test]
    fn loading_an_unsupported_rotation_names_file_part_and_legal_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("side.placement.layout.toml");
        std::fs::write(&path, "[components.R1]\nrotation = 45\n").unwrap();
        let err = SidecarLayout::load_from_file(&path).expect_err("45 is not a quarter turn");
        let message = err.to_string();
        for expected in ["side.placement.layout.toml", "R1", "45", "0, 90, 180, 270"] {
            assert!(
                message.contains(expected),
                "the diagnostic must name {expected}: {message}"
            );
        }
    }

    #[test]
    fn quarter_turn_rotations_round_trip_identically() {
        let toml = r"[components.R0]
rotation = 0

[components.R90]
rotation = 90

[components.R180]
rotation = 180

[components.R270]
rotation = 270
";
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        for (refdes, rotation) in [
            ("R0", Rotation::Zero),
            ("R90", Rotation::Ninety),
            ("R180", Rotation::OneEighty),
            ("R270", Rotation::TwoSeventy),
        ] {
            assert_eq!(sidecar.components[refdes].rotation, rotation, "{refdes}");
        }
        let written = toml::to_string(&sidecar).unwrap();
        let value: toml::Value = toml::from_str(&written).unwrap();
        for (refdes, degrees) in [("R0", 0), ("R90", 90), ("R180", 180), ("R270", 270)] {
            assert_eq!(
                value["components"][refdes]["rotation"].as_integer(),
                Some(degrees),
                "{refdes}: {written}"
            );
        }
        let again: SidecarLayout = toml::from_str(&written).unwrap();
        assert_eq!(again.components, sidecar.components);
    }

    #[test]
    fn relative_sidecar_entry_loads_without_absolute_coordinates() {
        let toml = r#"[components.C1]
relative_to = "U1"
dx = 2.5
dy = -1.0
rotation = 90
source = "agent"
priority = "hard"
"#;
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        let c1 = &sidecar.components["C1"];
        assert_eq!(c1.relative_to.as_deref(), Some("U1"));
        assert_eq!((c1.x, c1.y, c1.dx, c1.dy), (0.0, 0.0, 2.5, -1.0));
    }

    #[test]
    fn label_entries_load_with_their_own_fields() {
        let toml = r#"[labels.R1]
dx = 1.5
dy = -3.0
angle = 90
priority = "hard"

[labels.R2]
hide = true
"#;
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        let r1 = &sidecar.labels["R1"];
        assert_eq!((r1.dx, r1.dy, r1.angle), (Some(1.5), Some(-3.0), 90.0));
        assert_eq!(r1.priority, OverridePriority::Hard);
        let r2 = &sidecar.labels["R2"];
        assert_eq!(
            (r2.hide, r2.dx, r2.priority),
            (Some(true), None, OverridePriority::Soft)
        );
    }

    #[test]
    fn a_sidecar_without_labels_has_none_and_writes_none_back() {
        let sidecar: SidecarLayout = toml::from_str("[components.U1]\nx = 1.0\ny = 2.0\n").unwrap();
        assert!(sidecar.labels.is_empty());
        let written = toml::to_string(&sidecar).unwrap();
        assert!(!written.contains("[labels"), "{written}");
    }

    #[test]
    fn a_sidecar_without_vias_has_none_and_writes_none_back() {
        let sidecar: SidecarLayout = toml::from_str("[components.U1]\nx = 1.0\ny = 2.0\n").unwrap();
        assert!(sidecar.vias.is_empty());
        let written = toml::to_string(&sidecar).unwrap();
        assert!(!written.contains("vias"), "{written}");
    }

    #[test]
    fn vias_survive_a_round_trip() {
        let toml = "[[vias]]\nx = 33.0\ny = 16.0\nnet = \"GND\"\n";
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        assert_eq!(
            sidecar.vias,
            vec![SidecarVia {
                x: 33.0,
                y: 16.0,
                net: "GND".into()
            }]
        );
        let again: SidecarLayout = toml::from_str(&toml::to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(again.vias, sidecar.vias);
    }

    #[test]
    fn labels_survive_a_round_trip() {
        let toml = "[labels.C3]\nhide = true\n";
        let sidecar: SidecarLayout = toml::from_str(toml).unwrap();
        let again: SidecarLayout = toml::from_str(&toml::to_string(&sidecar).unwrap()).unwrap();
        assert_eq!(again.labels["C3"], sidecar.labels["C3"]);
    }

    fn test_board(pairs: &[(&str, Option<&str>)]) -> crate::Board {
        use synth_diagnostics::Span;
        use synth_ir::{Board, Component, ComponentId};
        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "t".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: pairs
                .iter()
                .enumerate()
                .map(|(i, (refdes, sheet))| Component {
                    id: ComponentId(i as u32),
                    refdes: (*refdes).to_string(),
                    kind: "resistor".to_string(),
                    part: None,
                    value: None,
                    dnp: false,
                    properties: std::collections::BTreeMap::new(),
                    placement_hint: None,
                    escape: None,
                    group: None,
                    sheet: sheet.map(str::to_string),
                    source_span: Span::new(0, 0),
                })
                .collect(),
            nets: Vec::new(),
            diff_pairs: Vec::new(),
            notes: Vec::new(),
            keepouts: Vec::new(),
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

    fn base_layout(ids: &[(u32, f64, f64)]) -> Layout {
        Layout {
            components: ids
                .iter()
                .map(|&(id, x, y)| crate::ComponentPlacement {
                    id: ComponentId(id),
                    center_mm: (x, y),
                    rotation: Rotation::Zero,
                })
                .collect(),
            wires: Vec::new(),
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            sheet_size: crate::SheetSize::A4,
        }
    }

    fn override_at(sheet: Option<&str>, x: f64, y: f64) -> SidecarPlacement {
        SidecarPlacement {
            layer: None,
            x,
            y,
            rotation: Rotation::Zero,
            sheet: sheet.map(str::to_string),
            source: OverrideSource::HumanDrag,
            priority: OverridePriority::Hard,
            timestamp: None,
            relative_to: None,
            dx: 0.0,
            dy: 0.0,
        }
    }

    #[test]
    fn override_applies_when_sheet_matches() {
        let board = test_board(&[("R1", Some("Power"))]);
        let mut layout = base_layout(&[(0, 10.0, 10.0)]);
        let mut sidecar = SidecarLayout::default();
        sidecar.merge_override("R1".into(), override_at(Some("Power"), 42.0, 43.0));
        let ids: HashMap<String, ComponentId> = HashMap::from([("R1".to_string(), ComponentId(0))]);
        sidecar.apply_to_layout(&board, &mut layout, &ids);
        assert_eq!(layout.components[0].center_mm, (42.0, 43.0));
    }

    #[test]
    fn stale_sheet_override_is_skipped() {
        // Recorded on "Power", but the component now lives on "Input":
        // sheet-local coordinates would misplace it, so skip.
        let board = test_board(&[("R1", Some("Input"))]);
        let mut layout = base_layout(&[(0, 10.0, 10.0)]);
        let mut sidecar = SidecarLayout::default();
        sidecar.merge_override("R1".into(), override_at(Some("Power"), 42.0, 43.0));
        let ids: HashMap<String, ComponentId> = HashMap::from([("R1".to_string(), ComponentId(0))]);
        sidecar.apply_to_layout(&board, &mut layout, &ids);
        assert_eq!(
            layout.components[0].center_mm,
            (10.0, 10.0),
            "override skipped"
        );
    }

    #[test]
    fn apply_to_layout_preserves_every_quarter_turn() {
        let board = test_board(&[("R1", None), ("R2", None), ("R3", None), ("R4", None)]);
        let mut layout = base_layout(&[(0, 1.0, 1.0), (1, 2.0, 2.0), (2, 3.0, 3.0), (3, 4.0, 4.0)]);
        let mut sidecar = SidecarLayout::default();
        for (i, rotation) in [
            Rotation::Zero,
            Rotation::Ninety,
            Rotation::OneEighty,
            Rotation::TwoSeventy,
        ]
        .into_iter()
        .enumerate()
        {
            let mut entry = override_at(None, 10.0 + i as f64, 20.0);
            entry.rotation = rotation;
            sidecar.merge_override(format!("R{}", i + 1), entry);
        }
        let ids: HashMap<String, ComponentId> = (0..4)
            .map(|i| (format!("R{}", i + 1), ComponentId(i)))
            .collect();
        sidecar.apply_to_layout(&board, &mut layout, &ids);
        let rotations: Vec<Rotation> = layout.components.iter().map(|p| p.rotation).collect();
        assert_eq!(
            rotations,
            vec![
                Rotation::Zero,
                Rotation::Ninety,
                Rotation::OneEighty,
                Rotation::TwoSeventy,
            ]
        );
    }

    #[test]
    fn sheet_blind_override_still_applies() {
        // Legacy files carry no sheet: apply as before.
        let board = test_board(&[("R1", Some("Power"))]);
        let mut layout = base_layout(&[(0, 10.0, 10.0)]);
        let mut sidecar = SidecarLayout::default();
        sidecar.merge_override("R1".into(), override_at(None, 42.0, 43.0));
        let ids: HashMap<String, ComponentId> = HashMap::from([("R1".to_string(), ComponentId(0))]);
        sidecar.apply_to_layout(&board, &mut layout, &ids);
        assert_eq!(layout.components[0].center_mm, (42.0, 43.0));
    }
}

#[cfg(test)]
mod forced_label_tests {
    use super::*;
    use synth_diagnostics::Span;
    use synth_ir::{Board, Component, ComponentId, Net, NetEndpoint, NetId, PinId};

    fn two_net_board() -> Board {
        let comp = |i: u32, refdes: &str| Component {
            id: ComponentId(i),
            refdes: refdes.to_string(),
            kind: "resistor".to_string(),
            part: None,
            value: None,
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
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "t".to_string(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![comp(0, "R1"), comp(1, "R2")],
            nets: vec![Net {
                id: NetId(0),
                name: "SIG".to_string(),
                auto_named: false,
                endpoints: vec![
                    NetEndpoint {
                        component: ComponentId(0),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                    NetEndpoint {
                        component: ComponentId(1),
                        pin: PinId(0),
                        source_span: Span::new(0, 0),
                    },
                ],
                netclass: None,
                voltage: None,
            }],
            diff_pairs: Vec::new(),
            notes: Vec::new(),
            keepouts: Vec::new(),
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

    fn layout_with_wire_on_net_zero() -> (Board, crate::Layout) {
        let board = two_net_board();
        let mut layout = crate::Layout {
            components: vec![
                crate::ComponentPlacement {
                    id: ComponentId(0),
                    center_mm: (10.0, 10.0),
                    rotation: Rotation::Zero,
                },
                crate::ComponentPlacement {
                    id: ComponentId(1),
                    center_mm: (40.0, 10.0),
                    rotation: Rotation::Zero,
                },
            ],
            wires: Vec::new(),
            junctions: Vec::new(),
            power_flags: Vec::new(),
            net_labels: Vec::new(),
            hierarchical_labels: Vec::new(),
            annotations: Vec::new(),
            group_boxes: Vec::new(),
            sheet_size: crate::SheetSize::A4,
        };
        layout.wires.push(crate::WirePath {
            net: NetId(0),
            points: vec![(10.0, 10.0), (40.0, 10.0)],
            junctions: Vec::new(),
        });
        (board, layout)
    }

    #[test]
    fn keep_placement_defaults_off_and_round_trips() {
        let off: SidecarLayout = toml::from_str("schema_version = 1\n").expect("parse");
        assert!(!off.keep_placement);
        assert!(
            !toml::to_string(&off)
                .expect("ser")
                .contains("keep_placement")
        );
        let on: SidecarLayout = toml::from_str("keep_placement = true\n").expect("parse");
        assert!(on.keep_placement);
        assert!(
            toml::to_string(&on)
                .expect("ser")
                .contains("keep_placement = true")
        );
    }

    #[test]
    fn forced_label_replaces_wire_and_persists() {
        let (board, mut layout) = layout_with_wire_on_net_zero();
        let mut sidecar = SidecarLayout::default();
        sidecar.forced_net_labels.push(ForcedNetLabel {
            net: "SIG".to_string(),
            source: OverrideSource::Agent,
        });

        // Re-running routing (a structural op) reintroduces the wire...
        crate::route_and_label(&board, &mut layout);
        // ...and applying forced labels afterwards must remove it again.
        sidecar.apply_forced_labels(&board, &mut layout);

        assert!(
            layout.wires.iter().all(|w| w.net != NetId(0)),
            "net 0 should be forced to labels, not wires; wires={:?} labels={:?}",
            layout.wires.iter().map(|w| w.net).collect::<Vec<_>>(),
            layout.net_labels.iter().map(|l| l.net).collect::<Vec<_>>()
        );
        assert_eq!(layout.net_labels.len(), 2, "one label per endpoint");
        assert!(layout.wires.iter().all(|w| w.net != NetId(0)));
    }

    #[test]
    fn forced_label_round_trips_through_toml() {
        let mut sidecar = SidecarLayout::default();
        sidecar.forced_net_labels.push(ForcedNetLabel {
            net: "SIG".to_string(),
            source: OverrideSource::Agent,
        });
        let dir = std::env::temp_dir().join(format!("synth_fnl_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("x.layout.toml");
        sidecar.save_to_file(&path).unwrap();
        let reloaded = SidecarLayout::load_from_file(&path)
            .expect("reload")
            .expect("sidecar exists");
        assert_eq!(reloaded.forced_net_labels.len(), 1);
        assert_eq!(reloaded.forced_net_labels[0].net, "SIG");
        let _ = std::fs::remove_file(&path);
    }

    // ----- Two namespaces: the coordinate-space regression -------------------
    //
    // Before the split one `<design>.layout.toml` fed both the sheet layout
    // and the PCB placer. A footprint dragged to board (63.5, 12) was then
    // read as sheet position 63.5 mm, which threw the part out of its group,
    // overflowed A2, and split the export into one near-empty sheet per
    // group. These tests pin both halves of the fix.

    #[test]
    fn canonical_names_replace_the_extension_and_differ_per_kind() {
        let design = Path::new("/p/board.synth");
        assert_eq!(
            SidecarKind::Schematic.canonical_path(design).unwrap(),
            PathBuf::from("/p/board.schematic.layout.toml"),
        );
        assert_eq!(
            SidecarKind::Placement.canonical_path(design).unwrap(),
            PathBuf::from("/p/board.placement.layout.toml"),
        );
        // The legacy name appends to the full filename and must not move,
        // or every pre-split sidecar is stranded in place.
        assert_eq!(
            SidecarKind::legacy_path(design).unwrap(),
            PathBuf::from("/p/board.synth.layout.toml"),
        );
    }

    #[test]
    fn schematic_resolution_refuses_the_deprecated_shared_file() {
        let dir = std::env::temp_dir().join(format!("synth_ns_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let design = dir.join("board.synth");

        // A pre-split sidecar, board millimetres, alone on disk.
        let mut legacy = SidecarLayout {
            schema_version: SIDECAR_SCHEMA_VERSION,
            ..Default::default()
        };
        legacy.merge_override(
            "L1".into(),
            SidecarPlacement {
                layer: None,
                x: 63.5,
                y: 12.0,
                rotation: Rotation::Zero,
                source: OverrideSource::Agent,
                priority: OverridePriority::Hard,
                sheet: None,
                timestamp: None,
                relative_to: None,
                dx: 0.0,
                dy: 0.0,
            },
        );
        legacy
            .save_to_file(&SidecarKind::legacy_path(&design).unwrap())
            .unwrap();

        // Placement keeps reading it, so existing board drags survive.
        assert_eq!(
            SidecarKind::Placement.resolve(&design),
            SidecarKind::legacy_path(&design),
            "placement must fall back to the deprecated file"
        );
        // The schematic must not: applying board millimetres to the sheet is
        // the bug, and it fails silently.
        assert_eq!(
            SidecarKind::Schematic.resolve(&design),
            None,
            "schematic must never read the deprecated shared file"
        );
        assert!(SidecarKind::Schematic.legacy_needs_migration(&design));
        let notice = SidecarKind::Schematic
            .migration_notice(&design)
            .expect("a notice when one is needed");
        assert!(notice.contains("board.schematic.layout.toml"), "{notice}");
        assert!(notice.contains("board.placement.layout.toml"), "{notice}");

        // Once the canonical schematic file exists it wins, and the notice
        // stops firing even though the legacy file is still there.
        SidecarLayout::default()
            .save_to_file(&SidecarKind::Schematic.canonical_path(&design).unwrap())
            .unwrap();
        assert_eq!(
            SidecarKind::Schematic.resolve(&design),
            SidecarKind::Schematic.canonical_path(&design),
            "canonical schematic file must take precedence"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_kind_reads_only_its_own_canonical_file() {
        let dir = std::env::temp_dir().join(format!("synth_ns2_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let design = dir.join("board.synth");

        // Both files exist, each with a single component in its own space.
        for (kind, refdes, x) in [
            (SidecarKind::Schematic, "R1", 210.82_f64),
            (SidecarKind::Placement, "L1", 63.5_f64),
        ] {
            let mut s = SidecarLayout {
                schema_version: SIDECAR_SCHEMA_VERSION,
                ..Default::default()
            };
            s.merge_override(
                refdes.into(),
                SidecarPlacement {
                    layer: None,
                    x,
                    y: 12.0,
                    rotation: Rotation::Zero,
                    source: OverrideSource::Agent,
                    priority: OverridePriority::Hard,
                    sheet: None,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                },
            );
            s.save_to_file(&kind.canonical_path(&design).unwrap())
                .unwrap();
        }

        // Resolution never crosses over, so neither consumer can see the
        // other's coordinates.
        assert_eq!(
            SidecarKind::Schematic
                .resolve(&design)
                .unwrap()
                .file_name()
                .unwrap(),
            "board.schematic.layout.toml"
        );
        assert_eq!(
            SidecarKind::Placement
                .resolve(&design)
                .unwrap()
                .file_name()
                .unwrap(),
            "board.placement.layout.toml"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn explicit_outline_parses_and_round_trips() {
        let text = "schema_version = 2\n\
                    [[outline]]\nx = 2.5\ny = -0.01\n\
                    [[outline]]\nx = 10.0\ny = -0.01\n\
                    [[outline]]\nx = 10.0\ny = 20.0\n\
                    [[outline]]\nx = 26.4\ny = 20.0\n";
        let sidecar: SidecarLayout = toml::from_str(text).expect("outline parses");
        assert_eq!(sidecar.outline.len(), 4);
        assert_eq!(sidecar.outline[1], SidecarPoint { x: 10.0, y: -0.01 });
        let written = toml::to_string(&sidecar).expect("outline serializes");
        assert!(written.contains("[[outline]]"));
    }

    #[test]
    fn unknown_forced_net_name_is_ignored() {
        let (board, mut layout) = layout_with_wire_on_net_zero();
        let mut sidecar = SidecarLayout::default();
        sidecar.forced_net_labels.push(ForcedNetLabel {
            net: "RENAMED_AWAY".to_string(),
            source: OverrideSource::Agent,
        });
        // Must not panic, and must leave the real net's wire alone.
        sidecar.apply_forced_labels(&board, &mut layout);
        assert!(layout.wires.iter().any(|w| w.net == NetId(0)));
    }
}

#[cfg(test)]
mod sorted_save_tests {
    use super::*;

    #[test]
    fn sorted_save_orders_component_tables_by_refdes() {
        let mut sidecar = SidecarLayout::default();
        for refdes in ["U3", "C1", "R2"] {
            sidecar.components.insert(
                refdes.to_string(),
                SidecarPlacement {
                    x: 1.0,
                    y: 2.0,
                    rotation: Rotation::Zero,
                    sheet: None,
                    source: OverrideSource::Agent,
                    priority: OverridePriority::Hard,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                    layer: None,
                },
            );
        }
        let path =
            std::env::temp_dir().join(format!("synth_sidecar_sorted_{}.toml", std::process::id()));
        sidecar.save_to_file_sorted(&path).expect("writes");
        let text = std::fs::read_to_string(&path).expect("reads");
        let _ = std::fs::remove_file(&path);
        let order: Vec<&str> = text
            .lines()
            .filter_map(|line| {
                line.strip_prefix("[components.")
                    .and_then(|rest| rest.strip_suffix(']'))
            })
            .collect();
        assert_eq!(order, ["C1", "R2", "U3"], "{text}");
    }
}
