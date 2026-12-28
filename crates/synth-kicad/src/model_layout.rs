// SPDX-License-Identifier: Apache-2.0
//! A board layout written by someone other than Synth's placer and router,
//! typically a language model, as two small typed files.
//!
//! `placement.toml` says where each part goes and what shape the board is;
//! `copper.toml` lists tracks, vias and zones by net name. Synth builds the
//! KiCad board from them: its own footprints, at those positions, with that
//! copper. The writer never touches KiCad's file format, so it cannot redraw
//! a footprint, invent a part or net, or leave a file KiCad cannot read.
//!
//! Both files are closed: an unknown field, part, net or layer is refused
//! with a message naming it, and nothing is built. Every part the design has
//! must be placed exactly once.
//!
//! Coordinates are KiCad's: millimetres, x to the right, y down, on the top
//! side looking down. A part's position is its footprint origin, the point
//! its pads are given against in the layout pack. Rotation is a quarter turn,
//! counter-clockwise as seen from the top, as KiCad shows it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use synth_layout::sidecar::{
    OverridePriority, OverrideSource, SIDECAR_SCHEMA_VERSION, SidecarLayout, SidecarPlacement,
};

/// The format version both files carry. An unknown version is refused.
pub const MODEL_LAYOUT_VERSION: u32 = 1;

/// `placement.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelPlacement {
    pub version: u32,
    /// The board outline, a closed polygon in millimetres. The last point
    /// joins back to the first.
    pub outline_mm: Vec<[f64; 2]>,
    #[serde(default, rename = "part")]
    pub parts: Vec<PlacedPart>,
}

/// One part's position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacedPart {
    /// The reference designator, as the layout pack lists it.
    #[serde(rename = "ref")]
    pub refdes: String,
    /// The footprint origin, in millimetres.
    pub x_mm: f64,
    pub y_mm: f64,
    /// 0, 90, 180 or 270.
    pub rotation_deg: f64,
    /// `top` or `bottom`.
    pub side: Side,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Top,
    Bottom,
}

/// `copper.toml`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelCopper {
    pub version: u32,
    #[serde(default, rename = "track")]
    pub tracks: Vec<Track>,
    #[serde(default, rename = "via")]
    pub vias: Vec<Via>,
    #[serde(default, rename = "zone")]
    pub zones: Vec<Zone>,
}

/// A track: straight segments through `points_mm`, on one layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub net: String,
    pub layer: String,
    pub width_mm: f64,
    pub points_mm: Vec<[f64; 2]>,
}

/// A via. Omitting `layers` makes a through via from F.Cu to B.Cu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Via {
    pub net: String,
    pub at_mm: [f64; 2],
    pub drill_mm: f64,
    pub diameter_mm: f64,
    /// Start and end copper layers; an inner-to-inner pair is a buried via.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layers: Option<[String; 2]>,
}

/// A copper pour, filled by KiCad when the board is checked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Zone {
    pub net: String,
    pub layer: String,
    pub outline_mm: Vec<[f64; 2]>,
    /// Gap to other nets. Give it: left out, KiCad pours with its own wide
    /// default gap (0.5 mm), and the pour then misses fine-pitch pads on its
    /// own net.
    #[serde(default)]
    pub clearance_mm: Option<f64>,
    /// Higher fills first where pours overlap. Defaults to 0.
    #[serde(default)]
    pub priority: Option<u32>,
    /// How pads on the pour's net join it. Defaults to `relief`, KiCad's
    /// default: thermal spokes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad_connection: Option<PadConnection>,
}

/// How a pour joins the pads on its own net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PadConnection {
    /// Solid copper up to the pad.
    Solid,
    /// Thermal relief spokes.
    Relief,
    /// Relief for a plated hole, solid for a surface-mount pad.
    ThtOnly,
    /// The pour keeps clear of the pads.
    None,
}

impl PadConnection {
    /// The word KiCad writes after `(connect_pads`; a relief writes none.
    fn kicad_word(self) -> &'static str {
        match self {
            Self::Solid => " yes",
            Self::Relief => "",
            Self::ThtOnly => " thru_hole_only",
            Self::None => " no",
        }
    }
}

/// Why a layout file was refused: the file, where in it, and what is wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InputError {
    pub file: &'static str,
    pub at: String,
    pub message: String,
}

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}: {}", self.file, self.at, self.message)
    }
}

fn err(file: &'static str, at: impl Into<String>, message: impl Into<String>) -> InputError {
    InputError {
        file,
        at: at.into(),
        message: message.into(),
    }
}

impl ModelPlacement {
    /// Read and parse `placement.toml`; a syntax error or unknown field is a
    /// single error naming the line.
    pub fn load(path: &Path) -> Result<Self, InputError> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| err("placement.toml", "file", e.to_string()))?;
        toml::from_str(&text).map_err(|e| err("placement.toml", "parse", e.to_string()))
    }

    /// Every way this placement does not fit the design: an unknown or
    /// repeated part, a part left out, a turn that is not a quarter, a
    /// non-finite number, an outline that is not a polygon.
    #[must_use]
    pub fn check(&self, design_refs: &BTreeSet<String>) -> Vec<InputError> {
        const F: &str = "placement.toml";
        let mut errors = Vec::new();
        if self.version != MODEL_LAYOUT_VERSION {
            errors.push(err(
                F,
                "version",
                format!(
                    "version {} is not supported; write version = {MODEL_LAYOUT_VERSION}",
                    self.version
                ),
            ));
        }
        check_polygon(F, "outline_mm", &self.outline_mm, &mut errors);
        let mut seen = BTreeSet::new();
        for (i, part) in self.parts.iter().enumerate() {
            let at = format!("part[{i}] ({})", part.refdes);
            if !design_refs.contains(&part.refdes) {
                errors.push(err(
                    F,
                    &at,
                    format!("{} is not a part of this design", part.refdes),
                ));
            }
            if !seen.insert(part.refdes.clone()) {
                errors.push(err(F, &at, format!("{} is placed twice", part.refdes)));
            }
            if !(part.x_mm.is_finite() && part.y_mm.is_finite()) {
                errors.push(err(F, &at, "x_mm and y_mm must be finite numbers"));
            }
            if quarter(part.rotation_deg).is_none() {
                errors.push(err(
                    F,
                    &at,
                    format!(
                        "rotation_deg {} is not 0, 90, 180 or 270",
                        part.rotation_deg
                    ),
                ));
            }
        }
        for missing in design_refs.difference(&seen) {
            errors.push(err(F, "part", format!("{missing} is not placed")));
        }
        errors
    }

    /// The positions as an imported placement sidecar the exporter keeps
    /// exactly. Call after [`Self::check`] found nothing.
    #[must_use]
    pub fn to_sidecar(&self) -> SidecarLayout {
        let mut sidecar = SidecarLayout {
            schema_version: SIDECAR_SCHEMA_VERSION,
            ..SidecarLayout::default()
        };
        for part in &self.parts {
            sidecar.components.insert(
                part.refdes.clone(),
                SidecarPlacement {
                    x: part.x_mm,
                    y: part.y_mm,
                    rotation: quarter(part.rotation_deg)
                        .and_then(synth_layout::Rotation::from_degrees)
                        .unwrap_or_default(),
                    sheet: None,
                    source: OverrideSource::Imported,
                    priority: OverridePriority::Hard,
                    timestamp: None,
                    relative_to: None,
                    dx: 0.0,
                    dy: 0.0,
                    layer: (part.side == Side::Bottom).then(|| "bottom".to_string()),
                },
            );
        }
        sidecar
    }
}

impl ModelPlacement {
    /// The placement exactly as written, for the exporter to draw as it is.
    ///
    /// A sidecar is an author's floorplan: the placer legalises it, seats
    /// connectors on edges and refits support parts, so the board it writes is
    /// not the one the model asked for. A model's placement is the finished
    /// placement; the finished-board checks judge it instead. Refs the board
    /// does not have are skipped, as `check` has already refused them.
    #[must_use]
    pub fn to_placement(&self, board: &synth_ir::Board) -> synth_place::Placement {
        let to_nm = |mm: f64| synth_geometry::mm_to_nm(mm);
        let components = self
            .parts
            .iter()
            .filter_map(|part| {
                let component = board.components.iter().find(|c| c.refdes == part.refdes)?;
                let rotation = match quarter(part.rotation_deg).unwrap_or(0) {
                    90 => synth_geometry::Rotation::Ninety,
                    180 => synth_geometry::Rotation::OneEighty,
                    270 => synth_geometry::Rotation::TwoSeventy,
                    _ => synth_geometry::Rotation::Zero,
                };
                let layer = match part.side {
                    Side::Top => synth_geometry::Layer::Top,
                    Side::Bottom => synth_geometry::Layer::Bottom,
                };
                let origin = synth_geometry::Point::new(to_nm(part.x_mm), to_nm(part.y_mm));
                Some(synth_place::ComponentPlacement {
                    id: component.id,
                    center: synth_place::courtyard_center_from_origin_on_layer(
                        component.part.as_ref(),
                        origin,
                        rotation,
                        layer,
                    ),
                    rotation,
                    layer,
                })
            })
            .collect();
        let xs = self.outline_mm.iter().map(|p| p[0]);
        let ys = self.outline_mm.iter().map(|p| p[1]);
        let min = synth_geometry::Point::new(
            to_nm(xs.clone().fold(f64::INFINITY, f64::min)),
            to_nm(ys.clone().fold(f64::INFINITY, f64::min)),
        );
        let max = synth_geometry::Point::new(
            to_nm(xs.fold(f64::NEG_INFINITY, f64::max)),
            to_nm(ys.fold(f64::NEG_INFINITY, f64::max)),
        );
        synth_place::Placement {
            board_outline: synth_geometry::Rect::new(min, max),
            components,
        }
    }
}

impl ModelCopper {
    /// The copper as `copper.toml` text.
    pub fn to_toml(&self) -> Result<String, toml::ser::Error> {
        toml::to_string(self)
    }

    /// Read and parse `copper.toml`.
    pub fn load(path: &Path) -> Result<Self, InputError> {
        let text =
            std::fs::read_to_string(path).map_err(|e| err("copper.toml", "file", e.to_string()))?;
        toml::from_str(&text).map_err(|e| err("copper.toml", "parse", e.to_string()))
    }

    /// Every way this copper does not fit the board: an unknown net or
    /// layer, a track with fewer than two points, a width or drill that is
    /// not positive, a via whose drill is not smaller than its diameter.
    #[must_use]
    pub fn check(&self, nets: &BTreeSet<String>, copper_layers: &[String]) -> Vec<InputError> {
        const F: &str = "copper.toml";
        let mut errors = Vec::new();
        if self.version != MODEL_LAYOUT_VERSION {
            errors.push(err(
                F,
                "version",
                format!(
                    "version {} is not supported; write version = {MODEL_LAYOUT_VERSION}",
                    self.version
                ),
            ));
        }
        let net_ok = |net: &str, at: &str, errors: &mut Vec<InputError>| {
            if !nets.contains(net) {
                errors.push(err(
                    F,
                    at,
                    format!("net `{net}` is not a net of this board"),
                ));
            }
        };
        let layer_ok = |layer: &str, at: &str, errors: &mut Vec<InputError>| {
            if !copper_layers.iter().any(|l| l == layer) {
                errors.push(err(
                    F,
                    at,
                    format!(
                        "layer `{layer}` is not a copper layer of this board ({})",
                        copper_layers.join(", ")
                    ),
                ));
            }
        };
        for (i, track) in self.tracks.iter().enumerate() {
            let at = format!("track[{i}] ({})", track.net);
            net_ok(&track.net, &at, &mut errors);
            layer_ok(&track.layer, &at, &mut errors);
            if !(track.width_mm.is_finite() && track.width_mm > 0.0) {
                errors.push(err(F, &at, "width_mm must be a positive number"));
            }
            if track.points_mm.len() < 2 {
                errors.push(err(F, &at, "a track needs at least two points"));
            }
            if track.points_mm.iter().flatten().any(|v| !v.is_finite()) {
                errors.push(err(F, &at, "points_mm must be finite numbers"));
            }
        }
        for (i, via) in self.vias.iter().enumerate() {
            let at = format!("via[{i}] ({})", via.net);
            net_ok(&via.net, &at, &mut errors);
            if let Some(layers) = &via.layers {
                layer_ok(&layers[0], &at, &mut errors);
                layer_ok(&layers[1], &at, &mut errors);
                if layers[0] == layers[1] {
                    errors.push(err(F, &at, "via start and end layers must differ"));
                }
            }
            if !(via.drill_mm.is_finite()
                && via.diameter_mm.is_finite()
                && via.drill_mm > 0.0
                && via.diameter_mm > via.drill_mm)
            {
                errors.push(err(
                    F,
                    &at,
                    "drill_mm must be positive and smaller than diameter_mm",
                ));
            }
            if via.at_mm.iter().any(|v| !v.is_finite()) {
                errors.push(err(F, &at, "at_mm must be finite numbers"));
            }
        }
        for (i, zone) in self.zones.iter().enumerate() {
            let at = format!("zone[{i}] ({})", zone.net);
            net_ok(&zone.net, &at, &mut errors);
            layer_ok(&zone.layer, &at, &mut errors);
            check_polygon(
                F,
                &format!("{at} outline_mm"),
                &zone.outline_mm,
                &mut errors,
            );
            if let Some(c) = zone.clearance_mm
                && !(c.is_finite() && c >= 0.0)
            {
                errors.push(err(F, &at, "clearance_mm must be zero or more"));
            }
        }
        errors
    }

    /// The copper as KiCad board items. `net_ids` maps each net name to the
    /// number the board file gives it; `uuid` names each item stably.
    #[must_use]
    pub fn to_kicad_items(
        &self,
        net_ids: &BTreeMap<String, u32>,
        mut uuid: impl FnMut(&str, usize) -> String,
    ) -> Vec<String> {
        let mut items = Vec::new();
        let mut index = 0usize;
        for track in &self.tracks {
            let net = net_ids.get(&track.net).copied().unwrap_or(0);
            for pair in track.points_mm.windows(2) {
                let [a, b] = [pair[0], pair[1]];
                if a == b {
                    continue;
                }
                items.push(format!(
                    "\t(segment\n\t\t(start {} {})\n\t\t(end {} {})\n\t\t(width {})\n\t\t(layer \"{}\")\n\t\t(net {net})\n\t\t(uuid \"{}\")\n\t)",
                    num(a[0]), num(a[1]), num(b[0]), num(b[1]),
                    num(track.width_mm), track.layer, uuid("segment", index)
                ));
                index += 1;
            }
        }
        for via in &self.vias {
            let net = net_ids.get(&via.net).copied().unwrap_or(0);
            let layers = via.layers.as_ref().map_or(("F.Cu", "B.Cu"), |layers| {
                (layers[0].as_str(), layers[1].as_str())
            });
            items.push(format!(
                "\t(via\n\t\t(at {} {})\n\t\t(size {})\n\t\t(drill {})\n\t\t(layers \"{}\" \"{}\")\n\t\t(net {net})\n\t\t(uuid \"{}\")\n\t)",
                num(via.at_mm[0]), num(via.at_mm[1]), num(via.diameter_mm),
                num(via.drill_mm), layers.0, layers.1, uuid("via", index)
            ));
            index += 1;
        }
        for zone in &self.zones {
            let net = net_ids.get(&zone.net).copied().unwrap_or(0);
            let mut pts = String::new();
            for p in &zone.outline_mm {
                let _ = write!(pts, " (xy {} {})", num(p[0]), num(p[1]));
            }
            let clearance = zone
                .clearance_mm
                .map_or_else(String::new, |c| format!("\n\t\t\t(clearance {})", num(c)));
            let connect = zone
                .pad_connection
                .unwrap_or(PadConnection::Relief)
                .kicad_word();
            items.push(format!(
                "\t(zone\n\t\t(net {net})\n\t\t(net_name \"{}\")\n\t\t(layer \"{}\")\n\t\t(uuid \"{}\")\n\t\t(priority {})\n\t\t(hatch edge 0.5)\n\t\t(connect_pads{connect}{clearance}\n\t\t)\n\t\t(fill yes\n\t\t\t(thermal_gap 0.25)\n\t\t\t(thermal_bridge_width 0.25)\n\t\t)\n\t\t(polygon\n\t\t\t(pts{pts})\n\t\t)\n\t)",
                zone.net, zone.layer, uuid("zone", index), zone.priority.unwrap_or(0)
            ));
            index += 1;
        }
        items
    }
}

/// The number after the first `(key ` in a zone's source, such as its
/// `(priority 1)` or the `(clearance 0.15)` inside `(connect_pads …)`. A rule
/// area's own clearances never reach here: rule areas are skipped.
fn zone_number(source: &str, key: &str) -> Option<f64> {
    zone_word(source, key)?
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite() && *v >= 0.0)
}

/// The word after the first `(key ` in a zone's source.
fn zone_word<'a>(source: &'a str, key: &str) -> Option<&'a str> {
    let at = source.find(&format!("({key} "))? + key.len() + 2;
    let rest = &source[at..];
    let end = rest.find(|c: char| c == ')' || c.is_whitespace())?;
    Some(&rest[..end])
}

/// A stable UUID for the `index`th item of `kind` a model's layout adds to
/// the board `board_name`, so rebuilding the same layout writes the same file.
#[must_use]
pub fn item_uuid(board_name: &str, kind: &str, index: usize) -> String {
    let project = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, board_name.as_bytes());
    crate::uuid_v5::derive_entity_uuid(&project, &format!("model-{kind}"), &index.to_string())
        .to_string()
}

/// The board outline as KiCad `Edge.Cuts` lines, one per polygon side.
#[must_use]
pub fn outline_items(
    outline: &[[f64; 2]],
    mut uuid: impl FnMut(&str, usize) -> String,
) -> Vec<String> {
    let n = outline.len();
    (0..n)
        .map(|i| {
            let (a, b) = (outline[i], outline[(i + 1) % n]);
            format!(
                "\t(gr_line\n\t\t(start {} {})\n\t\t(end {} {})\n\t\t(stroke\n\t\t\t(width 0.1)\n\t\t\t(type solid)\n\t\t)\n\t\t(layer \"Edge.Cuts\")\n\t\t(uuid \"{}\")\n\t)",
                num(a[0]), num(a[1]), num(b[0]), num(b[1]), uuid("edge", i)
            )
        })
        .collect()
}

/// Rebuild an exported board's text around a model's layout: drop the
/// exporter's outline, tracks, vias and zones, and put in `items` (the
/// model's outline and copper) before the board's closing parenthesis.
///
/// Only the board's own top-level items are touched. Footprints are copied
/// from KiCad's library verbatim, indentation and all, so an item inside one
/// (the antenna keep-out zone of an RF module, say) can look like a board
/// item line by line; the items are therefore found by bracket depth,
/// skipping quoted strings, and an item nested in a footprint is never one.
#[must_use]
pub fn replace_layout_items(board_text: &str, items: &[String]) -> String {
    let spans = top_level_items(board_text);
    let mut out = String::with_capacity(board_text.len());
    let mut kept_to = 0;
    for (start, end) in &spans {
        let item = &board_text[*start..*end];
        if dropped(item) {
            out.push_str(board_text[kept_to..*start].trim_end_matches([' ', '\t']));
            kept_to = *end;
            // Drop the line break that ended the removed item.
            if board_text[kept_to..].starts_with('\n') {
                kept_to += 1;
            }
        }
    }
    let close = board_text.rfind(')').unwrap_or(board_text.len());
    let close = close.max(kept_to);
    out.push_str(&board_text[kept_to..close]);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    for item in items {
        out.push_str(item);
        out.push('\n');
    }
    out.push_str(&board_text[close..]);
    out
}

/// The byte span of each item directly inside the outer `(kicad_pcb ...)`.
fn top_level_items(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut in_string = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            if b == b'\\' {
                i += 1;
            } else if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'(' {
            depth += 1;
            if depth == 2 {
                start = i;
            }
        } else if b == b')' {
            if depth == 2 {
                spans.push((start, i + 1));
            }
            depth = depth.saturating_sub(1);
        }
        i += 1;
    }
    spans
}

/// True for a board item the model's layout replaces.
fn dropped(item: &str) -> bool {
    let head = item
        .trim_start_matches('(')
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .next()
        .unwrap_or("");
    match head {
        "segment" | "arc" | "via" | "zone" => true,
        "gr_line" | "gr_rect" | "gr_arc" | "gr_poly" | "gr_circle" => {
            item.contains("(layer \"Edge.Cuts\")")
        }
        _ => false,
    }
}

/// The copper of a routed board as `copper.toml`: every track, via and pour,
/// by net name, so a layout author can fix a router's work in the same typed
/// file it writes from scratch, and `build-board` rebuilds the same board.
///
/// Consecutive segments of one net, layer and width that meet end to start
/// become one track. An arc is written as the short chords the reader samples
/// it into. Keep-outs and rule areas are not copper and are left out; a
/// footprint's own keep-out comes with its footprint.
#[must_use]
pub fn copper_from_board(board: &synth_drc::pcb_read::PcbBoard) -> ModelCopper {
    let mm = |nm: i64| -> f64 {
        #[allow(clippy::cast_precision_loss)]
        let v = nm as f64 / 1e6;
        (v * 1e6).round() / 1e6
    };
    // The net number names the net; the reader's `net_name` is the raw
    // token, which is the number itself in a `(net 3)` board.
    let net_of = |name: &Option<String>, id: Option<u32>| -> Option<String> {
        id.and_then(|id| board.nets.get(&id).cloned())
            .or_else(|| name.clone())
            .filter(|n| !n.is_empty())
    };
    let mut tracks: Vec<Track> = Vec::new();
    for segment in board.segments.iter().chain(&board.arc_chords) {
        let Some(net) = net_of(&segment.net_name, segment.net) else {
            continue;
        };
        let start = [mm(segment.start.x_nm), mm(segment.start.y_nm)];
        let end = [mm(segment.end.x_nm), mm(segment.end.y_nm)];
        let width_mm = mm(segment.width_nm);
        if let Some(last) = tracks.last_mut()
            && last.net == net
            && last.layer == segment.layer
            && (last.width_mm - width_mm).abs() < 1e-9
            && last.points_mm.last() == Some(&start)
        {
            last.points_mm.push(end);
            continue;
        }
        tracks.push(Track {
            net,
            layer: segment.layer.clone(),
            width_mm,
            points_mm: vec![start, end],
        });
    }
    let vias = board
        .vias
        .iter()
        .filter_map(|via| {
            Some(Via {
                net: net_of(&via.net_name, via.net)?,
                at_mm: [mm(via.at.x_nm), mm(via.at.y_nm)],
                drill_mm: mm(via.drill_nm),
                diameter_mm: mm(via.size_nm),
                layers: (via.layers.len() >= 2).then(|| {
                    [
                        via.layers[0].clone(),
                        via.layers[via.layers.len() - 1].clone(),
                    ]
                }),
            })
        })
        .collect();
    let mut zones = Vec::new();
    for zone in &board.zones {
        if zone.rule_area || !zone.keepout.is_empty() {
            continue;
        }
        let Some(net) = net_of(&zone.net_name, zone.net) else {
            continue;
        };
        for (layer, outline) in &zone.outlines {
            zones.push(Zone {
                net: net.clone(),
                layer: layer.clone(),
                outline_mm: outline.iter().map(|p| [mm(p.x_nm), mm(p.y_nm)]).collect(),
                clearance_mm: zone_number(&zone.source, "clearance"),
                priority: zone_word(&zone.source, "priority").and_then(|p| p.parse().ok()),
                pad_connection: Some(match zone.connect_pads {
                    synth_drc::pcb_read::PadConnect::Solid => PadConnection::Solid,
                    synth_drc::pcb_read::PadConnect::Relief => PadConnection::Relief,
                    synth_drc::pcb_read::PadConnect::ThtOnly => PadConnection::ThtOnly,
                    synth_drc::pcb_read::PadConnect::None => PadConnection::None,
                }),
            });
        }
    }
    ModelCopper {
        version: MODEL_LAYOUT_VERSION,
        tracks,
        vias,
        zones,
    }
}

/// Each `(net N "name")` declaration at the top of a board file.
#[must_use]
pub fn net_ids(board_text: &str) -> BTreeMap<String, u32> {
    let mut ids = BTreeMap::new();
    for line in board_text.lines() {
        let Some(rest) = line.strip_prefix("\t(net ") else {
            continue;
        };
        let Some((id, name)) = rest.split_once(' ') else {
            continue;
        };
        let Ok(id) = id.parse::<u32>() else { continue };
        let name = name.trim_end_matches(')').trim_matches('"');
        if !name.is_empty() {
            ids.insert(name.to_string(), id);
        }
    }
    ids
}

/// The board's copper layer names, from its layer table.
#[must_use]
pub fn copper_layers(board_text: &str) -> Vec<String> {
    let mut layers = Vec::new();
    let mut in_table = false;
    for line in board_text.lines() {
        if line == "\t(layers" {
            in_table = true;
            continue;
        }
        if in_table {
            if line == "\t)" {
                break;
            }
            // (0 "F.Cu" signal) / (4 "In1.Cu" power "GND")
            if let Some(name) = line.split('"').nth(1)
                && name.ends_with(".Cu")
            {
                layers.push(name.to_string());
            }
        }
    }
    layers
}

fn check_polygon(file: &'static str, at: &str, points: &[[f64; 2]], errors: &mut Vec<InputError>) {
    if points.len() < 3 {
        errors.push(err(file, at, "a polygon needs at least three points"));
    } else if points.iter().flatten().any(|v| !v.is_finite()) {
        errors.push(err(file, at, "points must be finite numbers"));
    } else if shoelace(points).abs() < 1e-6 {
        errors.push(err(file, at, "the polygon has no area"));
    }
}

fn shoelace(points: &[[f64; 2]]) -> f64 {
    let n = points.len();
    (0..n)
        .map(|i| {
            let (a, b) = (points[i], points[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum::<f64>()
        / 2.0
}

fn quarter(degrees: f64) -> Option<u32> {
    let normalized = degrees.rem_euclid(360.0);
    [0_u32, 90, 180, 270]
        .into_iter()
        .find(|turn| (normalized - f64::from(*turn)).abs() < 1e-6)
}

/// A millimetre value as KiCad writes it: up to six decimals, no trailing
/// zeros.
fn num(v: f64) -> String {
    let s = format!("{v:.6}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" {
        "0".to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refs(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    const PLACEMENT: &str = r#"
version = 1
outline_mm = [[0, 0], [40, 0], [40, 30], [0, 30]]

[[part]]
ref = "U1"
x_mm = 20
y_mm = 15
rotation_deg = 90
side = "top"

[[part]]
ref = "C1"
x_mm = 25.5
y_mm = 15
rotation_deg = 0
side = "bottom"
"#;

    #[test]
    fn a_complete_placement_becomes_hard_imported_positions() {
        let placement: ModelPlacement = toml::from_str(PLACEMENT).unwrap();
        assert!(placement.check(&refs(&["U1", "C1"])).is_empty());
        let sidecar = placement.to_sidecar();
        let u1 = &sidecar.components["U1"];
        assert_eq!(
            (u1.x, u1.y, u1.rotation),
            (20.0, 15.0, synth_layout::Rotation::Ninety)
        );
        assert_eq!(u1.priority, OverridePriority::Hard);
        assert_eq!(sidecar.components["C1"].layer.as_deref(), Some("bottom"));
    }

    #[test]
    fn unknown_missing_repeated_and_off_quarter_parts_are_refused() {
        let mut placement: ModelPlacement = toml::from_str(PLACEMENT).unwrap();
        placement.parts[1].refdes = "U1".into();
        placement.parts[0].rotation_deg = 45.0;
        placement.parts.push(PlacedPart {
            refdes: "X9".into(),
            x_mm: 1.0,
            y_mm: 1.0,
            rotation_deg: 0.0,
            side: Side::Top,
        });
        let messages: Vec<String> = placement
            .check(&refs(&["U1", "C1"]))
            .into_iter()
            .map(|e| e.message)
            .collect();
        assert!(
            messages.iter().any(|m| m.contains("45 is not 0, 90")),
            "{messages:?}"
        );
        assert!(
            messages.iter().any(|m| m == "U1 is placed twice"),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m == "X9 is not a part of this design"),
            "{messages:?}"
        );
        assert!(
            messages.iter().any(|m| m == "C1 is not placed"),
            "{messages:?}"
        );
    }

    #[test]
    fn an_unknown_field_is_refused_when_reading() {
        let text = PLACEMENT.replace("side = \"top\"", "side = \"top\"\nlocked = true");
        assert!(toml::from_str::<ModelPlacement>(&text).is_err());
    }

    #[test]
    fn copper_with_unknown_nets_or_layers_is_refused() {
        let copper: ModelCopper = toml::from_str(
            r#"
version = 1
[[track]]
net = "VBUS"
layer = "In1.Cu"
width_mm = 0.4
points_mm = [[0, 0]]
[[via]]
net = "NOPE"
at_mm = [1, 1]
drill_mm = 0.6
diameter_mm = 0.3
"#,
        )
        .unwrap();
        let messages: Vec<String> = copper
            .check(&refs(&["VBUS", "GND"]), &["F.Cu".into(), "B.Cu".into()])
            .into_iter()
            .map(|e| e.message)
            .collect();
        assert!(
            messages.iter().any(|m| m.starts_with("layer `In1.Cu`")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m == "a track needs at least two points"),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m == "net `NOPE` is not a net of this board"),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|m| m.starts_with("drill_mm must be positive")),
            "{messages:?}"
        );
    }

    #[test]
    fn copper_becomes_kicad_items_on_the_boards_net_numbers() {
        let copper: ModelCopper = toml::from_str(
            r#"
version = 1
[[track]]
net = "VBUS"
layer = "F.Cu"
width_mm = 0.5
points_mm = [[1, 2], [3, 2], [3, 5.25]]
[[via]]
net = "GND"
at_mm = [3, 5.25]
drill_mm = 0.3
diameter_mm = 0.6
[[via]]
net = "GND"
at_mm = [4, 6]
drill_mm = 0.1
diameter_mm = 0.2
layers = ["F.Cu", "In1.Cu"]
[[zone]]
net = "GND"
layer = "B.Cu"
outline_mm = [[0, 0], [10, 0], [10, 10], [0, 10]]
"#,
        )
        .unwrap();
        let ids: BTreeMap<String, u32> = [("VBUS".to_string(), 3), ("GND".to_string(), 1)].into();
        let items = copper.to_kicad_items(&ids, |kind, i| format!("{kind}-{i}"));
        assert_eq!(items.len(), 5, "two segments, two vias and a zone");
        assert!(items[0].contains("(start 1 2)") && items[0].contains("(end 3 2)"));
        assert!(items[1].contains("(end 3 5.25)") && items[1].contains("(net 3)"));
        assert!(items[2].contains("(drill 0.3)") && items[2].contains("(net 1)"));
        assert!(items[2].contains("(layers \"F.Cu\" \"B.Cu\")"));
        assert!(items[3].contains("(drill 0.1)") && items[3].contains("(net 1)"));
        assert!(items[3].contains("(layers \"F.Cu\" \"In1.Cu\")"));
        assert!(items[4].contains("(net_name \"GND\")") && items[4].contains("(xy 10 10)"));
    }

    #[test]
    fn a_zone_inside_a_footprint_is_kept_however_it_is_indented() {
        // A library footprint copied verbatim: its keep-out zone sits at
        // one tab, as a board-level pour would.
        let board = "(kicad_pcb\n\t(version 20260206)\n\t(footprint\n\t\t\"RF_Module:ESP32-WROOM-32\"\n\t(zone\n\t\t(layers \"F.Cu\" \"B.Cu\")\n\t\t(keepout\n\t\t\t(tracks not_allowed)\n\t\t)\n\t)\n\t\t(property \"Reference\" \"U1 (\\\"rf\\\")\")\n\t)\n\t(zone\n\t\t(net 1)\n\t)\n)\n";
        let rebuilt = replace_layout_items(board, &[]);
        assert!(rebuilt.contains("(tracks not_allowed)"), "{rebuilt}");
        assert!(!rebuilt.contains("(net 1)"), "{rebuilt}");
        assert!(rebuilt.contains("U1 (\\\"rf\\\")"), "{rebuilt}");
        assert!(rebuilt.trim_end().ends_with(')'), "{rebuilt}");
    }

    #[test]
    fn a_routed_boards_copper_reads_back_as_copper_toml() {
        let board = "(kicad_pcb\n\t(version 20260206)\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t\t(4 \"In1.Cu\" signal)\n\t)\n\t(net 0 \"\")\n\t(net 1 \"VBUS\")\n\t(net 2 \"GND\")\n\t(segment (start 1 2) (end 3 2) (width 0.5) (layer \"F.Cu\") (net 1) (uuid \"a\"))\n\t(segment (start 3 2) (end 3 5.25) (width 0.5) (layer \"F.Cu\") (net 1) (uuid \"b\"))\n\t(segment (start 9 9) (end 9 12) (width 0.25) (layer \"B.Cu\") (net 1) (uuid \"c\"))\n\t(via (at 3 5.25) (size 0.6) (drill 0.3) (layers \"F.Cu\" \"B.Cu\") (net 2) (uuid \"d\"))\n\t(via blind (at 4 6) (size 0.2) (drill 0.1) (layers \"F.Cu\" \"In1.Cu\") (net 2) (uuid \"e\"))\n\t(zone (net 2) (net_name \"GND\") (layer \"B.Cu\") (uuid \"f\") (priority 1) (connect_pads yes (clearance 0.15)) (polygon (pts (xy 0 0) (xy 10 0) (xy 10 10) (xy 0 10))))\n)\n";
        let parsed = synth_drc::pcb_read::PcbBoard::parse(board).expect("parse");
        let copper = copper_from_board(&parsed);
        assert_eq!(copper.tracks.len(), 2, "{copper:?}");
        assert_eq!(
            copper.tracks[0].points_mm,
            vec![[1.0, 2.0], [3.0, 2.0], [3.0, 5.25]]
        );
        assert_eq!(copper.tracks[0].net, "VBUS");
        assert_eq!(copper.tracks[1].layer, "B.Cu");
        assert_eq!(copper.vias.len(), 2);
        assert_eq!(
            (copper.vias[0].drill_mm, copper.vias[0].diameter_mm),
            (0.3, 0.6)
        );
        assert_eq!(
            copper.vias[0].layers,
            Some(["F.Cu".to_string(), "B.Cu".to_string()])
        );
        assert_eq!(
            copper.vias[1].layers,
            Some(["F.Cu".to_string(), "In1.Cu".to_string()])
        );
        assert_eq!(copper.zones.len(), 1);
        assert_eq!(copper.zones[0].outline_mm.len(), 4);
        // A router's solid pour stays solid: as a relief, its spokes starve
        // on fine-pitch pads and KiCad calls the ground pads unconnected.
        assert_eq!(copper.zones[0].pad_connection, Some(PadConnection::Solid));
        // Its clearance and priority come too: without them KiCad pours with
        // its own default gap and the pour never reaches 0.5 mm-pitch pads.
        assert_eq!(copper.zones[0].clearance_mm, Some(0.15));
        assert_eq!(copper.zones[0].priority, Some(1));
        let nets = BTreeMap::from([("GND".to_string(), 2)]);
        let written = copper
            .to_kicad_items(&nets, |kind, i| format!("{kind}-{i}"))
            .join("\n");
        assert!(written.contains("(connect_pads yes"), "{written}");
        // What it writes reads back as the same file.
        let text = toml::to_string(&copper).expect("toml");
        assert_eq!(toml::from_str::<ModelCopper>(&text).expect("read"), copper);
    }

    #[test]
    fn the_exporters_outline_and_copper_are_replaced_and_the_rest_kept() {
        let board = "(kicad_pcb\n\t(version 20260206)\n\t(layers\n\t\t(0 \"F.Cu\" signal)\n\t\t(2 \"B.Cu\" signal)\n\t\t(25 \"Edge.Cuts\" user)\n\t)\n\t(net 0 \"\")\n\t(net 1 \"GND\")\n\t(gr_line\n\t\t(start 0 0)\n\t\t(end 9 0)\n\t\t(layer \"Edge.Cuts\")\n\t)\n\t(gr_line\n\t\t(start 0 0)\n\t\t(end 9 0)\n\t\t(layer \"F.SilkS\")\n\t)\n\t(footprint \"R\"\n\t\t(layer \"F.Cu\")\n\t)\n\t(zone\n\t\t(net 1)\n\t)\n)\n";
        assert_eq!(copper_layers(board), vec!["F.Cu", "B.Cu"]);
        assert_eq!(net_ids(board).get("GND"), Some(&1));
        let rebuilt = replace_layout_items(board, &["\t(via\n\t)".to_string()]);
        assert!(!rebuilt.contains("Edge.Cuts\")\n\t)"), "{rebuilt}");
        assert!(rebuilt.contains("F.SilkS"), "{rebuilt}");
        assert!(rebuilt.contains("(footprint \"R\""), "{rebuilt}");
        assert!(!rebuilt.contains("(zone"), "{rebuilt}");
        assert!(rebuilt.ends_with("\t(via\n\t)\n)\n"), "{rebuilt}");
    }
}
