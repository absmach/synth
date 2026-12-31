// SPDX-License-Identifier: Apache-2.0

//! The copper sidecar: a board's tracks, arcs, vias and zones, kept beside
//! the imported source so an export can put them back.
//!
//! The KiCad import drops no copper into the `.synth` source — the source
//! language describes a netlist and a placement, not geometry. Keeping the
//! board's copper in a separate, versioned file is what lets an unchanged
//! import export the board it came from, while an edit keeps only the copper
//! that still fits.
//!
//! Each item is kept verbatim, net name and all, so a re-export does not have
//! to reconstruct fields this crate does not model (zone thermals, via
//! plating, locked flags). The sidecar records the part snapshot the copper
//! was taken against; an item whose net no longer has the same pads, or whose
//! parts moved, is dropped rather than carried stale.
//!
//! The file is versioned. An unknown version is refused, never guessed at:
//! the fields it carries may not mean what this version means.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use synth_drc::pcb_read::PcbBoard;

/// Suffix of the copper sidecar written beside the source.
pub const COPPER_SIDECAR_SUFFIX: &str = ".copper.toml";

/// The sidecar schema this Synth writes and reads.
pub const COPPER_SIDECAR_VERSION: u32 = 1;

/// How far two placed footprints may differ and still count as unmoved, in
/// millimetres. KiCad writes four decimals; a re-export may round the last.
const MOVE_TOLERANCE_MM: f64 = 0.001;

/// Nets, pads and parts a board had when its copper was read.
///
/// The copper is valid only against this snapshot. Comparing it with the
/// export says which nets may keep their copper.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperPart {
    pub refdes: String,
    /// The registry part the import mapped the footprint to. A part swapped
    /// in the source changes this, and its copper is stale even if it sits in
    /// the same place.
    pub part: String,
    /// `x`, `y` in board millimetres.
    pub at_mm: [f64; 2],
    pub rotation_deg: f64,
    /// The side the part is placed on, `F.Cu` or `B.Cu`.
    pub layer: String,
    /// Pad number to the net name the pad carried.
    #[serde(default)]
    pub pads: BTreeMap<String, String>,
}

/// One piece of copper, kept as written.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperItem {
    pub kind: CopperKind,
    /// The net name the item bound to. Empty for copper on no net.
    pub net: String,
    /// The `(segment …)`, `(arc …)`, `(via …)` or `(zone …)` block.
    pub sexp: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopperKind {
    Track,
    Arc,
    Via,
    Zone,
}

/// Everything needed to write a board's copper back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CopperSidecar {
    pub version: u32,
    #[serde(default)]
    pub parts: Vec<CopperPart>,
    #[serde(default)]
    pub items: Vec<CopperItem>,
    /// KiCad rule areas whose restrictions the Synth source model cannot
    /// express. Kept verbatim so an unchanged import/export does not drop
    /// active keepouts or silently weaken them.
    #[serde(default)]
    pub rule_areas: Vec<String>,
}

/// Why a sidecar cannot be read or used.
#[derive(Debug, thiserror::Error)]
pub enum CopperError {
    #[error(
        "E-SYNTH-KICAD-107: copper sidecar `{path}` declares version {found}; this Synth reads version {expected}"
    )]
    UnsupportedVersion {
        path: String,
        found: u64,
        expected: u32,
    },
    #[error("E-SYNTH-KICAD-107: cannot read copper sidecar `{path}`: {detail}")]
    Read { path: String, detail: String },
    #[error("E-SYNTH-KICAD-107: cannot write copper sidecar `{path}`: {detail}")]
    Write { path: String, detail: String },
    #[error("E-SYNTH-KICAD-107: the exported board `{path}` could not be read back: {detail}")]
    Board { path: String, detail: String },
}

/// The sidecar path that belongs to a design: `<stem>.copper.toml` beside it.
#[must_use]
pub fn sidecar_path_for(design: &Path) -> PathBuf {
    design.with_extension(COPPER_SIDECAR_SUFFIX.trim_start_matches('.'))
}

impl CopperSidecar {
    /// Read a board's copper into a sidecar, restricted to the parts the
    /// import actually carried over.
    ///
    /// `imported` maps each imported reference designator to the registry
    /// part the import chose. A footprint the import skipped (no reference,
    /// bad identifier) is absent from the map and left out of the snapshot:
    /// the export cannot have it, and including it would drop the copper on
    /// every net it touched.
    #[must_use]
    pub fn from_board(board: &PcbBoard, imported: &BTreeMap<String, String>) -> Self {
        let parts: Vec<CopperPart> = board
            .footprints
            .iter()
            .filter_map(|footprint| {
                imported
                    .get(footprint.reference.trim())
                    .map(|part| (footprint, part))
            })
            .map(|(footprint, part)| CopperPart {
                refdes: footprint.reference.trim().to_string(),
                part: part.clone(),
                at_mm: [footprint.at.x_mm(), footprint.at.y_mm()],
                rotation_deg: footprint.rotation_deg,
                layer: footprint.layer.clone(),
                pads: footprint
                    .pads
                    .iter()
                    .filter(|pad| !pad.number.is_empty())
                    .filter_map(|pad| {
                        pad.net_name
                            .as_deref()
                            .filter(|net| !net.is_empty())
                            .map(|net| (pad.number.clone(), net.to_string()))
                    })
                    .collect(),
            })
            .collect();

        let net_name = |code: Option<u32>, written: Option<&String>| {
            code.and_then(|code| board.nets.get(&code))
                .or(written)
                .cloned()
                .unwrap_or_default()
        };

        let mut items: Vec<CopperItem> = Vec::new();
        for segment in &board.segments {
            items.push(CopperItem {
                kind: CopperKind::Track,
                net: net_name(segment.net, segment.net_name.as_ref()),
                sexp: segment.source.clone(),
            });
        }
        for arc in &board.arcs {
            items.push(CopperItem {
                kind: CopperKind::Arc,
                net: net_name(arc.net, arc.net_name.as_ref()),
                sexp: arc.source.clone(),
            });
        }
        for via in &board.vias {
            items.push(CopperItem {
                kind: CopperKind::Via,
                net: net_name(via.net, via.net_name.as_ref()),
                sexp: via.source.clone(),
            });
        }
        for zone in &board.zones {
            if zone.rule_area {
                continue;
            }
            if zone.net.is_none() && zone.net_name.is_none() {
                continue;
            }
            items.push(CopperItem {
                kind: CopperKind::Zone,
                net: net_name(zone.net, zone.net_name.as_ref()),
                sexp: zone.source.clone(),
            });
        }

        Self {
            version: COPPER_SIDECAR_VERSION,
            parts,
            items,
            rule_areas: board
                .zones
                .iter()
                .filter(|zone| {
                    zone.rule_area && !crate::project_import::rule_area_is_representable(zone)
                })
                .map(|zone| zone.source.clone())
                .collect(),
        }
    }

    /// Load a sidecar, refusing a version this Synth does not know.
    ///
    /// # Errors
    /// [`CopperError`] when the file is unreadable, malformed, or declares a
    /// version other than [`COPPER_SIDECAR_VERSION`].
    pub fn load(path: &Path) -> Result<Self, CopperError> {
        let text = std::fs::read_to_string(path).map_err(|e| CopperError::Read {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        let value: toml::Value = toml::from_str(&text).map_err(|e| CopperError::Read {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        if let Some(found) = value.get("version").and_then(toml::Value::as_integer)
            && found != i64::from(COPPER_SIDECAR_VERSION)
        {
            return Err(CopperError::UnsupportedVersion {
                path: path.display().to_string(),
                // A negative version cannot match; report it as-is.
                found: u64::try_from(found).unwrap_or(u64::MAX),
                expected: COPPER_SIDECAR_VERSION,
            });
        }
        let sidecar: Self = value.try_into().map_err(|e| CopperError::Read {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        if sidecar.version != COPPER_SIDECAR_VERSION {
            return Err(CopperError::UnsupportedVersion {
                path: path.display().to_string(),
                found: u64::from(sidecar.version),
                expected: COPPER_SIDECAR_VERSION,
            });
        }
        Ok(sidecar)
    }

    /// Write this sidecar to `path`.
    ///
    /// # Errors
    /// [`CopperError::Write`] when the file cannot be serialized or written.
    pub fn save(&self, path: &Path) -> Result<(), CopperError> {
        let text = toml::to_string_pretty(self).map_err(|e| CopperError::Write {
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        std::fs::write(path, text).map_err(|e| CopperError::Write {
            path: path.display().to_string(),
            detail: e.to_string(),
        })
    }

    /// Every net and layer this sidecar brings a zone for.
    pub(crate) fn poured(&self) -> BTreeSet<(String, String)> {
        self.items
            .iter()
            .filter(|item| item.kind == CopperKind::Zone && !item.net.is_empty())
            .flat_map(|item| {
                zone_layers(&item.sexp)
                    .into_iter()
                    .map(|layer| (item.net.clone(), layer))
            })
            .collect()
    }

    /// How many items of each kind this sidecar holds.
    #[must_use]
    pub fn counts(&self) -> CopperCounts {
        let mut counts = CopperCounts::default();
        for item in &self.items {
            match item.kind {
                CopperKind::Track => counts.tracks += 1,
                CopperKind::Arc => counts.arcs += 1,
                CopperKind::Via => counts.vias += 1,
                CopperKind::Zone => counts.zones += 1,
            }
        }
        counts
    }

    /// Merge this sidecar's copper into an exported `.kicad_pcb` text.
    ///
    /// An item is kept only when its net survived the edit: the net still
    /// exists, its pads are the same set, and every part on it is where it
    /// was. Anything else is dropped and reported, never carried stale.
    ///
    /// # Errors
    /// [`CopperError::Board`] when the exported board cannot be read back.
    pub fn merge(
        &self,
        pcb_text: &str,
        exported_parts: &BTreeMap<String, String>,
    ) -> Result<CopperMerge, CopperError> {
        let exported = PcbBoard::parse(pcb_text).map_err(|e| CopperError::Board {
            path: "<exported board>".to_string(),
            detail: e.to_string(),
        })?;
        let codes: BTreeMap<&str, u32> = exported
            .nets
            .iter()
            .filter(|(code, _)| **code != 0)
            .map(|(code, name)| (name.as_str(), *code))
            .collect();
        let endpoints = pads_by_net(&exported);
        let placed: BTreeMap<&str, [f64; 2]> = exported
            .footprints
            .iter()
            .map(|f| (f.reference.trim(), [f.at.x_mm(), f.at.y_mm()]))
            .collect();
        let changed = self.changed_parts(&exported, &placed, exported_parts);
        // A pour's fill is derived from every pad and track on the board, not
        // just its own net's. Once any part has changed, the stored fill still
        // clears the pads that were there at import, so writing it back puts
        // stale copper on the board: a part moved into the pour can be shorted
        // by a fill no check re-derived. An unfilled pour is refilled by KiCad
        // on load and by `kicad-cli --refill-zones`, so that is the safe form.
        let refill = !changed.is_empty();
        let mut report = CopperMergeReport::default();
        // A declared power plane (`netclass … plane`) is still poured by the
        // exporter on its own inner layers. A sidecar zone on a net and layer
        // the export already pours is represented by that pour, and emitting
        // the sidecar block as well would put two zones with the same net and
        // layer (and often the same UUID) on the board, which KiCad's refill
        // cannot resolve.
        let exported_zones: BTreeSet<(String, String)> = exported
            .zones
            .iter()
            .filter(|zone| !zone.rule_area)
            .filter_map(|zone| zone_net(&exported, zone).map(|net| (net, zone.layers.clone())))
            .flat_map(|(net, layers)| layers.into_iter().map(move |layer| (net.clone(), layer)))
            .collect();

        let mut blocks: Vec<String> = self.rule_areas.clone();
        for item in &self.items {
            let kept = !item.net.is_empty()
                && codes.contains_key(item.net.as_str())
                && endpoints.get(&item.net).is_some_and(|now| {
                    // The snapshot's pads must still all be on the net. A pad
                    // the export *adds* to it (a power leg the exporter fans
                    // out) asks for new copper; it does not make the copper
                    // that is already there stale.
                    self.snapshot_endpoints(&item.net).is_subset(now)
                })
                && self.parts_on_net(&item.net).is_disjoint(&changed);
            // A kept zone the export already pours is represented by that
            // pour; it is copper kept, not copper dropped.
            let replaced = kept
                && item.kind == CopperKind::Zone
                && zone_layers(&item.sexp)
                    .iter()
                    .any(|layer| exported_zones.contains(&(item.net.clone(), layer.clone())));
            match item.kind {
                CopperKind::Track => {
                    if kept {
                        report.tracks_kept += 1;
                    } else {
                        report.tracks_dropped += 1;
                    }
                }
                CopperKind::Arc => {
                    if kept {
                        report.arcs_kept += 1;
                    } else {
                        report.arcs_dropped += 1;
                    }
                }
                CopperKind::Via => {
                    if kept {
                        report.vias_kept += 1;
                    } else {
                        report.vias_dropped += 1;
                    }
                }
                CopperKind::Zone => {
                    if kept {
                        report.zones_kept += 1;
                        if replaced {
                            report.zones_replaced += 1;
                        }
                    } else {
                        report.zones_dropped += 1;
                    }
                }
            }
            if kept && !replaced {
                let block = with_net(&item.sexp, codes[item.net.as_str()]);
                let block = if item.kind == CopperKind::Zone {
                    let block = with_net_name(&block, &item.net);
                    if refill { without_fills(&block) } else { block }
                } else {
                    block
                };
                blocks.push(block);
            } else if !kept {
                report.dropped_nets.insert(item.net.clone());
            }
        }
        report.kept = report.tracks_kept + report.arcs_kept + report.vias_kept + report.zones_kept;
        report.dropped = report.tracks_dropped
            + report.arcs_dropped
            + report.vias_dropped
            + report.zones_dropped;

        Ok(CopperMerge {
            text: insert_blocks(pcb_text, &blocks),
            report,
        })
    }

    /// The parts whose identity, placement or pad nets differ from this
    /// snapshot.
    fn changed_parts(
        &self,
        exported: &PcbBoard,
        placed: &BTreeMap<&str, [f64; 2]>,
        exported_parts: &BTreeMap<String, String>,
    ) -> BTreeSet<String> {
        let mut changed = BTreeSet::new();
        for part in &self.parts {
            let Some(footprint) = exported
                .footprints
                .iter()
                .find(|f| f.reference.trim() == part.refdes)
            else {
                changed.insert(part.refdes.clone());
                continue;
            };
            let here = placed
                .get(part.refdes.as_str())
                .copied()
                .unwrap_or_default();
            let moved = (here[0] - part.at_mm[0]).abs() > MOVE_TOLERANCE_MM
                || (here[1] - part.at_mm[1]).abs() > MOVE_TOLERANCE_MM;
            let turn =
                (footprint.rotation_deg - part.rotation_deg + 180.0).rem_euclid(360.0) - 180.0;
            let rotated = turn.abs() > MOVE_TOLERANCE_MM;
            // Every pad the board had must still carry the net it had. A pad
            // the exporter adds to this part (a fanned-out power leg the board
            // left open) is new work for the router, not a stale connection.
            let pads_match = part.pads.iter().all(|(number, net)| {
                footprint
                    .pads
                    .iter()
                    .find(|pad| &pad.number == number)
                    .and_then(|pad| pad.net_name.as_deref())
                    .filter(|net| !net.is_empty())
                    == Some(net.as_str())
            });
            let swapped = exported_parts.get(&part.refdes) != Some(&part.part);
            if moved || rotated || swapped || footprint.layer != part.layer || !pads_match {
                changed.insert(part.refdes.clone());
            }
        }
        changed
    }

    /// The `(refdes, pad)` endpoints this snapshot recorded on a net.
    fn snapshot_endpoints(&self, net: &str) -> BTreeSet<(String, String)> {
        let mut out = BTreeSet::new();
        for part in &self.parts {
            for (pad, pad_net) in &part.pads {
                if pad_net == net {
                    out.insert((part.refdes.clone(), pad.clone()));
                }
            }
        }
        out
    }

    /// The parts this snapshot had on a net.
    fn parts_on_net(&self, net: &str) -> BTreeSet<String> {
        self.parts
            .iter()
            .filter(|part| part.pads.values().any(|pad_net| pad_net == net))
            .map(|part| part.refdes.clone())
            .collect()
    }
}

/// Item counts in a sidecar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopperCounts {
    pub tracks: usize,
    pub arcs: usize,
    pub vias: usize,
    pub zones: usize,
}

/// What a merge kept and dropped.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CopperMergeReport {
    pub tracks_kept: usize,
    pub tracks_dropped: usize,
    pub arcs_kept: usize,
    pub arcs_dropped: usize,
    pub vias_kept: usize,
    pub vias_dropped: usize,
    pub zones_kept: usize,
    pub zones_dropped: usize,
    /// Kept zones the export pours itself, so their block was not written.
    pub zones_replaced: usize,
    pub kept: usize,
    pub dropped: usize,
    /// Nets whose copper was dropped, so the report names what was lost.
    pub dropped_nets: BTreeSet<String>,
}

/// An exported board with the sidecar's copper merged in.
#[derive(Debug, Clone, PartialEq)]
pub struct CopperMerge {
    pub text: String,
    pub report: CopperMergeReport,
}

/// The net a zone is poured on, by name.
fn zone_net(board: &PcbBoard, zone: &synth_drc::pcb_read::Zone) -> Option<String> {
    zone.net
        .and_then(|code| board.nets.get(&code))
        .or(zone.net_name.as_ref())
        .filter(|net| !net.is_empty())
        .cloned()
}

/// The copper layers a stored zone block names.
///
/// The zone's own layer declaration is the first `(layer …)` or `(layers …)`
/// in the block; every later one belongs to a `filled_polygon`.
fn zone_layers(sexp: &str) -> Vec<String> {
    let mut quoted = false;
    let bytes = sexp.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => {
                let rest = &sexp[i + 1..];
                let handled = rest.strip_prefix("layers").or_else(|| {
                    rest.strip_prefix("layer")
                        .filter(|after| after.starts_with(|c: char| c.is_whitespace()))
                });
                if let Some(after) = handled
                    && after.starts_with(|c: char| c.is_whitespace() || c == '"')
                {
                    return after
                        .split('"')
                        .skip(1)
                        .step_by(2)
                        .filter(|name| name.ends_with(".Cu"))
                        .map(ToString::to_string)
                        .collect();
                }
            }
            _ => {}
        }
        i += 1;
    }
    Vec::new()
}

/// The `(refdes, pad)` endpoints per net, from a board.
fn pads_by_net(board: &PcbBoard) -> BTreeMap<String, BTreeSet<(String, String)>> {
    let mut out: BTreeMap<String, BTreeSet<(String, String)>> = BTreeMap::new();
    for footprint in &board.footprints {
        for pad in &footprint.pads {
            if pad.number.is_empty() {
                continue;
            }
            if let Some(net) = pad.net_name.as_deref().filter(|net| !net.is_empty()) {
                out.entry(net.to_string())
                    .or_default()
                    .insert((footprint.reference.trim().to_string(), pad.number.clone()));
            }
        }
    }
    out
}

/// Point a stored copper block at the export's net code.
///
/// The block was written against the input board's numbering; the export
/// numbers its nets from the source. The net is the first `(net …)` group in
/// every track, via and zone, which is the only place this rewrites.
fn with_net(sexp: &str, code: u32) -> String {
    let bytes = sexp.as_bytes();
    let mut quoted = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => {
                if let Some(after) = sexp[i + 1..].strip_prefix("net")
                    && after.starts_with(|c: char| c.is_whitespace() || c == '(' || c == ')')
                {
                    let mut depth = 0_usize;
                    let mut inner_quoted = false;
                    let mut j = i;
                    while j < bytes.len() {
                        match bytes[j] {
                            b'\\' if inner_quoted => j += 1,
                            b'"' => inner_quoted = !inner_quoted,
                            b'(' if !inner_quoted => depth += 1,
                            b')' if !inner_quoted => {
                                depth -= 1;
                                if depth == 0 {
                                    break;
                                }
                            }
                            _ => {}
                        }
                        j += 1;
                    }
                    let mut out = String::with_capacity(sexp.len());
                    out.push_str(&sexp[..i]);
                    out.push_str("(net ");
                    out.push_str(&code.to_string());
                    out.push(')');
                    out.push_str(sexp.get(j + 1..).unwrap_or_default());
                    return out;
                }
            }
            _ => {}
        }
        i += 1;
    }
    sexp.to_string()
}

/// A zone block without its stored `filled_polygon` children.
///
/// The block otherwise keeps its outline, settings and priority, so KiCad has
/// everything it needs to refill it from the board it is written onto.
fn without_fills(sexp: &str) -> String {
    let bytes = sexp.as_bytes();
    let mut out = String::with_capacity(sexp.len());
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut skip: Option<usize> = None;
    let mut copied = 0_usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quoted => i += 1,
            b'"' => quoted = !quoted,
            b'(' if !quoted => {
                if depth == 1
                    && skip.is_none()
                    && sexp[i + 1..]
                        .strip_prefix("filled_polygon")
                        .is_some_and(|rest| rest.starts_with(|c: char| c.is_whitespace()))
                {
                    out.push_str(&sexp[copied..i]);
                    skip = Some(i);
                }
                depth += 1;
            }
            b')' if !quoted => {
                depth = depth.saturating_sub(1);
                if depth == 1 && skip.take().is_some() {
                    copied = i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if skip.is_some() {
        // An unbalanced block is not a zone this can edit safely.
        return sexp.to_string();
    }
    out.push_str(&sexp[copied..]);
    out
}

/// Give a stored zone block the exported net's name.
///
/// KiCad writes a zone's net as the code plus a separate `(net_name "…")`.
/// A block that came from a name-only `(net "GND")` loses the name when the
/// code is substituted, and a zone with a code and no name is poured on no
/// net at all — the board loads with the right outline and connects nothing.
fn with_net_name(sexp: &str, name: &str) -> String {
    let quoted = format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""));
    if let Some(start) = sexp.find("(net_name") {
        let open = sexp[start..].find('"').map(|offset| start + offset);
        let close =
            open.and_then(|open| sexp[open + 1..].find('"').map(|offset| open + 1 + offset));
        if let (Some(open), Some(close)) = (open, close) {
            let mut out = String::with_capacity(sexp.len() + quoted.len());
            out.push_str(&sexp[..open]);
            out.push_str(&quoted);
            out.push_str(&sexp[close + 1..]);
            return out;
        }
    }
    // No name yet: put one right after the zone's `(net …)` group.
    let Some(net) = sexp.find("(net ") else {
        return sexp.to_string();
    };
    let Some(close) = sexp[net..].find(')').map(|offset| net + offset) else {
        return sexp.to_string();
    };
    let mut out = String::with_capacity(sexp.len() + quoted.len() + 12);
    out.push_str(&sexp[..=close]);
    out.push_str("\n\t\t(net_name ");
    out.push_str(&quoted);
    out.push(')');
    out.push_str(&sexp[close + 1..]);
    out
}

/// Put the kept blocks before the board's closing parenthesis.
fn insert_blocks(pcb_text: &str, blocks: &[String]) -> String {
    if blocks.is_empty() {
        return pcb_text.to_string();
    }
    let Some(close) = pcb_text.rfind(')') else {
        return pcb_text.to_string();
    };
    let mut text =
        String::with_capacity(pcb_text.len() + blocks.iter().map(String::len).sum::<usize>());
    text.push_str(&pcb_text[..close]);
    for block in blocks {
        text.push('\n');
        text.push_str(block);
    }
    text.push('\n');
    text.push_str(&pcb_text[close..]);
    text
}
