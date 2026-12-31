// SPDX-License-Identifier: Apache-2.0

//! The `.kicad_pro` settings the board import carries: net classes and the
//! board's manufacturing limits.
//!
//! KiCad keeps a board's net classes in its project file, not in the
//! `.kicad_pcb`. The import reads what Synth's net-class model can express
//! (width, clearance, via geometry, membership) and reports the rest rather
//! than dropping it.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;
use synth_drc::ManufacturerProfile;

use super::ImportReport;

/// The net classes read from a project file.
#[derive(Debug, Default, Clone)]
pub(crate) struct NetClasses {
    pub classes: Vec<ImportedNetClass>,
    /// Net name to class name, as the project assigns them.
    pub assignments: BTreeMap<String, String>,
    /// Net-name patterns and the class each gives, in the project's order.
    patterns: Vec<(String, String)>,
    /// The manufacturing limits the project states, by the name a `limits`
    /// block gives each, in mm.
    pub limits: Vec<(&'static str, f64)>,
    /// Additional board-wide fabrication minima expressed with Synth's
    /// `minimum` statement (currently the microvia floors).
    pub minimums: Vec<(&'static str, f64)>,
    /// The stated limits the board's own copper breaks.
    pub mismatches: Vec<LimitMismatch>,
    /// The board's named rule areas, each with the limits the rules of its
    /// `.kicad_dru` state for copper inside it.
    pub areas: Vec<synth_ir::LimitArea>,
    /// The project file, for diagnostics.
    file: String,
}

#[derive(Debug, Clone)]
pub(crate) struct ImportedNetClass {
    pub name: String,
    pub trace_width_mm: Option<f64>,
    pub clearance_mm: Option<f64>,
    pub via_diameter_mm: Option<f64>,
    pub via_drill_mm: Option<f64>,
    /// The layers this class floods. Empty for a class with no plane.
    pub plane_layers: Vec<String>,
    /// Whether that plane is a ground.
    pub ground: bool,
}

/// Whether a KiCad net-class pattern names `net`: `*` stands for any run of
/// characters and `?` for one, over the whole name.
fn pattern_names(pattern: &str, net: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let net: Vec<char> = net.chars().collect();
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < net.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|c| *c == '?' || *c == net[n]) {
            p += 1;
            n += 1;
        } else if let Some((at, from)) = star {
            p = at + 1;
            n = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// A net class whose via geometry had to be raised to the process floor.
struct RaisedVia {
    profile: String,
    old_diameter_mm: f64,
    old_drill_mm: f64,
    diameter_mm: f64,
    drill_mm: f64,
}

/// The limits the imported board will be held to: the default profile with
/// the project's own limits in place of its figures, as
/// `ManufacturerProfile::resolve_for_board` resolves a board that names no
/// manufacturer.
fn limits_profile(limits: &[(&'static str, f64)]) -> ManufacturerProfile {
    let mut own = synth_ir::DesignLimits::default();
    for (name, mm) in limits {
        let slot = match *name {
            "min_trace_width" => &mut own.min_trace_width,
            "min_clearance" => &mut own.min_clearance,
            "min_via_diameter" => &mut own.min_via_diameter,
            "min_drill" => &mut own.min_drill,
            "min_annular_ring" => &mut own.min_annular_ring,
            "min_pth_annular_ring" => &mut own.min_pth_annular_ring,
            "min_hole_clearance" => &mut own.min_hole_clearance,
            _ => &mut own.min_edge_clearance,
        };
        *slot = Some(synth_ir::Length(synth_geometry::mm_to_nm(*mm)));
    }
    let default = ManufacturerProfile::jlc_standard();
    if own.is_empty() {
        default
    } else {
        default.with_limits(&own, "design limits")
    }
}

/// Raise a class's effective via pair to the floor of the limits that will
/// judge it.
///
/// The import writes no `manufacturer`, so `E-SYNTH-PROCESS-003` judges the
/// result against the project's own limits, and against `jlc-standard` for
/// each one the project does not state. KiCad's stock net class carries a
/// 0.889 mm via over a 0.635 mm drill, a 0.127 mm annular ring: on a project
/// that states a wider ring it is a rule the import's own validator rejects,
/// on a board that may place no via at all. The class is written as the
/// nearest pair the floor plates, and the caller reports the change the way a
/// snapped rotation is reported. A pair already at the floor is left exactly
/// as read.
fn raise_via_to_process_floor(
    profile: &ManufacturerProfile,
    diameter_mm: Option<f64>,
    drill_mm: Option<f64>,
) -> Option<RaisedVia> {
    if diameter_mm.is_none() && drill_mm.is_none() {
        return None;
    }
    let outer_nm = diameter_mm.map_or(
        synth_ir::NetClass::DEFAULT_VIA_DIAMETER.0,
        synth_geometry::mm_to_nm,
    );
    let hole_nm = drill_mm.map_or(
        synth_ir::NetClass::DEFAULT_VIA_DRILL.0,
        synth_geometry::mm_to_nm,
    );
    let floored_hole = hole_nm.max(profile.min_drill_diameter_nm);
    let floored_outer = outer_nm
        .max(floored_hole + 2 * profile.min_annular_ring_nm)
        .max(profile.min_via_diameter_nm());
    if (floored_outer, floored_hole) == (outer_nm, hole_nm) {
        return None;
    }
    Some(RaisedVia {
        profile: profile.name.clone(),
        old_diameter_mm: synth_geometry::nm_to_mm(outer_nm),
        old_drill_mm: synth_geometry::nm_to_mm(hole_nm),
        diameter_mm: synth_geometry::nm_to_mm(floored_outer),
        drill_mm: synth_geometry::nm_to_mm(floored_hole),
    })
}

impl NetClasses {
    /// Give each net the class of the first pattern that names it. A net the
    /// project assigns by name keeps that class.
    pub fn assign_patterns<'a>(
        &mut self,
        nets: &(impl Iterator<Item = &'a str> + Clone),
        report: &mut ImportReport,
    ) {
        for (pattern, class) in std::mem::take(&mut self.patterns) {
            let mut named = false;
            for net in nets.clone().filter(|net| pattern_names(&pattern, net)) {
                named = true;
                self.assignments
                    .entry(net.to_string())
                    .or_insert_with(|| class.clone());
            }
            if !named {
                report.warn_in(
                    &self.file,
                    "W-SYNTH-KICAD-103",
                    "netclass",
                    &class,
                    format!(
                        "netclass pattern `{pattern}` names no net on the board and was not imported; only `*` and `?` are read, not regular expressions"
                    ),
                );
            }
        }
    }

    /// Give `net` a class of its own that floods `layers`. It keeps the
    /// widths and clearance of the class the net was in, so its neighbours
    /// there do not become planes with it. When the project's class only
    /// names this net, keep that class and add the plane there; otherwise
    /// create a dedicated class for the net.
    pub fn add_plane(&mut self, net: &str, layers: Vec<String>, ground: bool) {
        let assigned = self.assignments.get(net).cloned();
        if let Some(name) = assigned.as_deref()
            && !self
                .assignments
                .iter()
                .any(|(other, class)| other != net && class == name)
            && let Some(class) = self.classes.iter_mut().find(|class| class.name == name)
        {
            class.plane_layers = layers;
            class.ground = ground;
            return;
        }
        let base = self
            .assignments
            .get(net)
            .and_then(|name| self.classes.iter().find(|class| class.name == *name))
            .or_else(|| self.classes.iter().find(|class| class.name == "Default"));
        let mut class = base.cloned().unwrap_or(ImportedNetClass {
            name: String::new(),
            trace_width_mm: None,
            clearance_mm: None,
            via_diameter_mm: None,
            via_drill_mm: None,
            plane_layers: Vec::new(),
            ground: false,
        });
        let mut name = format!("{net} plane");
        while self.declared(&name) {
            name.push('_');
        }
        class.name.clone_from(&name);
        class.plane_layers = layers;
        class.ground = ground;
        self.classes.push(class);
        self.assignments.insert(net.to_string(), name);
    }

    pub fn declared(&self, name: &str) -> bool {
        self.classes.iter().any(|class| class.name == name)
    }
}

/// Read `<board stem>.kicad_pro` beside the board. A missing or unreadable
/// project file is reported and leaves the exporter defaults in place; it is
/// never a reason to refuse the board itself.
pub(crate) fn read(board: &Path, report: &mut ImportReport) -> NetClasses {
    let board_name = report.board_name.clone();
    let path = board.with_extension("kicad_pro");
    if !path.is_file() {
        report.warn(
            "W-SYNTH-KICAD-103",
            "kicad_pro",
            &board_name,
            "no .kicad_pro beside the board; net classes were not imported and the exporter defaults apply",
        );
        return NetClasses::default();
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-103",
                "kicad_pro",
                &board_name,
                format!(
                    "{} could not be read ({e}); net classes were not imported",
                    path.display()
                ),
            );
            return NetClasses::default();
        }
    };
    let json: Value = match serde_json::from_str(&text) {
        Ok(json) => json,
        Err(e) => {
            report.warn_in(
                &path.display().to_string(),
                "W-SYNTH-KICAD-103",
                "kicad_pro",
                &board_name,
                format!(
                    "{} is not valid JSON ({e}); net classes were not imported",
                    path.display()
                ),
            );
            return NetClasses::default();
        }
    };
    let mut out = NetClasses {
        minimums: minimums(&json),
        ..NetClasses::default()
    };
    let Some(settings) = json.get("net_settings") else {
        report.warn_in(
            &path.display().to_string(),
            "W-SYNTH-KICAD-103",
            "kicad_pro",
            &board_name,
            "the .kicad_pro carries no net_settings; net classes were not imported",
        );
        return out;
    };
    let file = path.display().to_string();

    let mut diff_pair_classes: Vec<String> = Vec::new();
    let mut unmapped_fields: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for class in settings
        .get("classes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(name) = class.get("name").and_then(Value::as_str) else {
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                &board_name,
                "a net class in the .kicad_pro has no name and was skipped",
            );
            continue;
        };
        let number = |key: &str| class.get(key).and_then(Value::as_f64);
        let imported = ImportedNetClass {
            name: name.to_string(),
            trace_width_mm: number("track_width"),
            clearance_mm: number("clearance"),
            via_diameter_mm: number("via_diameter"),
            via_drill_mm: number("via_drill"),
            plane_layers: Vec::new(),
            ground: false,
        };
        if imported.trace_width_mm.is_none()
            && imported.clearance_mm.is_none()
            && imported.via_diameter_mm.is_none()
            && imported.via_drill_mm.is_none()
        {
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                name,
                "the class declares no width, clearance or via geometry Synth can express; it was skipped",
            );
            continue;
        }
        if class.get("diff_pair_width").is_some() || class.get("diff_pair_gap").is_some() {
            diff_pair_classes.push(name.to_string());
        }
        for key in [
            "microvia_diameter",
            "microvia_drill",
            "bus_width",
            "tuning_profile",
        ] {
            let present = class.get(key).is_some_and(|value| match value {
                Value::Null => false,
                Value::String(text) => !text.is_empty(),
                _ => true,
            });
            if present {
                unmapped_fields
                    .entry(key)
                    .or_default()
                    .push(name.to_string());
            }
        }
        out.classes.push(imported);
    }
    if !diff_pair_classes.is_empty() {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "netclass",
            &diff_pair_classes.join(", "),
            "diff-pair width and gap are not mapped: Synth declares a differential pair on a pair of nets, and the board alone does not say which nets form one",
        );
    }
    for (field, classes) in &unmapped_fields {
        report.warn_in(
            &file,
            "W-SYNTH-KICAD-103",
            "netclass",
            field,
            format!(
                "`{field}` is not part of Synth's net-class model; it was not imported for {}",
                classes.join(", ")
            ),
        );
    }

    if let Some(assignments) = settings
        .get("netclass_assignments")
        .and_then(Value::as_object)
    {
        for (net, class) in assignments {
            if let Some(class) = class.as_str() {
                out.assignments.insert(net.clone(), class.to_string());
            }
        }
    }
    for entry in settings
        .get("netclass_patterns")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let text = |key: &str| entry.get(key).and_then(Value::as_str);
        if let (Some(pattern), Some(class)) = (text("pattern"), text("netclass")) {
            out.patterns.push((pattern.to_string(), class.to_string()));
        }
    }
    out.limits = limits(&json, &file, report);
    out.file = file;
    out
}

/// A limit the project states and the board's own copper breaks. The import
/// does not choose between the two: the stated limit is written as it is, and
/// this says what the board uses.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LimitMismatch {
    /// The limit's name in a `limits` block, e.g. `min_drill`.
    pub limit: String,
    /// The design rule in the `.kicad_pro` it was read from.
    pub kicad_rule: String,
    /// The limit as the project states it, in mm.
    pub stated_mm: f64,
    /// The smallest size the board's own copper has, in mm.
    pub found_mm: f64,
    /// How many items of the board are below the stated limit.
    pub items: usize,
    /// What those items are, e.g. `vias` or `plated through-hole pad rings`.
    pub what: String,
    /// The finding the board check raises for them, which an `override`
    /// names.
    pub finding: String,
    /// The area whose own limit the items break, where it is an area's and
    /// not the board's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<String>,
}

impl LimitMismatch {
    /// The limit with the size the board uses: the line that changes the
    /// stated limit to it.
    pub(crate) fn limit_line(&self) -> String {
        format!("{} {}mm", self.limit, super::trim_mm(self.found_mm))
    }

    /// The statement that keeps the stated limit and accepts the board's own
    /// copper down to the size it uses. The owner writes it, with a reason.
    pub(crate) fn override_line(&self) -> Option<String> {
        (self.found_mm > 0.0).then(|| {
            format!(
                "override \"{}\" \"{}\" \"<why the board is right>\"",
                self.finding,
                self.limit_line()
            )
        })
    }
}

/// The board's own copper that a stated limit bounds, each piece with where
/// it lies, since an area may state a limit of its own. Sizes in nm.
#[derive(Debug, Default, Clone)]
pub(crate) struct CopperSizes {
    pub vias: Vec<ViaSize>,
    pub tracks: Vec<TrackSize>,
    /// Drills in through-hole and non-plated through-hole pads. A part's
    /// hole is held to the board's limit wherever it lies, as the board
    /// check holds it.
    pub pad_drills: Vec<i64>,
    /// Conservative minimum ring widths around plated through-hole pads.
    pub pth_pad_rings: Vec<i64>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ViaSize {
    pub at: (i64, i64),
    pub diameter: i64,
    pub drill: i64,
}

#[derive(Debug, Clone)]
pub(crate) struct TrackSize {
    /// The points the track's centre line runs through: its two ends, and
    /// the middle of an arc between them.
    pub path: Vec<(i64, i64)>,
    pub width: i64,
    pub layer: String,
}

/// One piece of copper as a limit sees it: the size the limit bounds, the
/// points its centre line runs through, how far it reaches to each side, and
/// its layer (`None` for a via, which is on all of them).
struct Piece<'a> {
    size: i64,
    path: Vec<(i64, i64)>,
    reach: i64,
    layer: Option<&'a str>,
}

/// The stated limit a piece of copper is held to: the last area it has any
/// part in that states the limit, as KiCad takes the last rule that matches,
/// or else the board's own. `None` where neither states one.
fn limit_held<'a>(
    limit: &str,
    board_mm: Option<f64>,
    areas: &'a [synth_ir::LimitArea],
    path: &[(i64, i64)],
    reach: i64,
    layer: Option<&str>,
) -> Option<(Option<&'a str>, i64)> {
    let own = areas.iter().rev().find_map(|area| {
        let stated = area
            .limits
            .entries()
            .iter()
            .find(|(name, _)| *name == limit)
            .and_then(|(_, stated)| *stated)?;
        let meets = || {
            path.windows(2).any(|leg| area.meets(leg[0], leg[1], reach))
                || path.len() == 1 && area.meets(path[0], path[0], reach)
        };
        (area.covers_layer(layer) && meets()).then_some((Some(area.name.as_str()), stated.0))
    });
    own.or_else(|| board_mm.map(|mm| (None, synth_geometry::mm_to_nm(mm))))
}

impl NetClasses {
    /// Compare the limits the project states with the copper the board has,
    /// and report each limit that copper breaks (`W-SYNTH-KICAD-110`).
    ///
    /// A board whose rule says a 0.3 mm hole and whose vias are drilled
    /// 0.2 mm was built with the 0.2 mm hole: KiCad reports the difference in
    /// DRC and nowhere else. Which of the two is right is the owner's to say,
    /// so the stated limit stays as written and the mismatch is reported,
    /// with both ways to settle it.
    ///
    /// Each piece is held to the limit that holds where it lies: inside an
    /// area that states the limit, the area's. A via drilled 0.2 mm under a
    /// rule that allows 0.2 mm there breaks nothing.
    pub(crate) fn check_limits_against(&mut self, copper: &CopperSizes, report: &mut ImportReport) {
        let areas = self.areas.clone();
        let areas = areas.as_slice();
        // The limit, what breaks it (one, several), what breaks it inside an
        // area (one, several), and the finding the board check raises.
        let compared: [(&str, [&str; 2], [&str; 2], &str); 5] = [
            (
                "min_trace_width",
                ["track", "tracks"],
                ["track", "tracks"],
                "track_width",
            ),
            (
                "min_via_diameter",
                ["via", "vias"],
                ["via", "vias"],
                "via_diameter",
            ),
            (
                "min_drill",
                ["via or part hole", "vias or part holes"],
                ["via", "vias"],
                "drill_out_of_range",
            ),
            (
                "min_annular_ring",
                ["via annular ring", "via annular rings"],
                ["via annular ring", "via annular rings"],
                "annular_width",
            ),
            (
                "min_pth_annular_ring",
                [
                    "plated through-hole pad ring",
                    "plated through-hole pad rings",
                ],
                [
                    "plated through-hole pad ring",
                    "plated through-hole pad rings",
                ],
                "annular_width",
            ),
        ];
        for (limit, board_words, area_words, finding) in compared {
            let board_mm = self
                .limits
                .iter()
                .find(|(name, _)| *name == limit)
                .map(|(_, mm)| *mm);
            let rings_allow_zero = matches!(limit, "min_annular_ring" | "min_pth_annular_ring");
            // Each piece's size and where it lies, for this limit.
            let pieces: Vec<Piece<'_>> = match limit {
                "min_trace_width" => copper
                    .tracks
                    .iter()
                    .map(|track| Piece {
                        size: track.width,
                        path: track.path.clone(),
                        reach: track.width / 2,
                        layer: Some(track.layer.as_str()),
                    })
                    .collect(),
                "min_pth_annular_ring" => Vec::new(),
                _ => copper
                    .vias
                    .iter()
                    .filter_map(|via| {
                        let size = match limit {
                            "min_via_diameter" => via.diameter,
                            "min_drill" => via.drill,
                            _ if via.diameter > 0 && via.drill > 0 => {
                                ((via.diameter - via.drill) / 2).max(0)
                            }
                            _ => return None,
                        };
                        Some(Piece {
                            size,
                            path: vec![via.at],
                            reach: via.diameter / 2,
                            layer: None,
                        })
                    })
                    .collect(),
            };
            // The holes and rings of parts: held to the board's own limit
            // wherever they lie.
            let part_sizes: &[i64] = match limit {
                "min_drill" => &copper.pad_drills,
                "min_pth_annular_ring" => &copper.pth_pad_rings,
                _ => &[],
            };
            let counts = |size: i64| size > 0 || rings_allow_zero && size == 0;
            // Below the limit, by who states it: the board first, then each
            // area in the order written. The stated limit, the smallest size
            // found and how many.
            // Each piece that counts, with who states its limit and the limit.
            let mut held: Vec<(Option<&str>, i64, i64)> = Vec::new();
            for Piece {
                size,
                path,
                reach,
                layer,
            } in pieces
            {
                if !counts(size) {
                    continue;
                }
                if let Some((area, limit_nm)) =
                    limit_held(limit, board_mm, areas, &path, reach, layer)
                {
                    held.push((area, limit_nm, size));
                }
            }
            if let Some(board_mm) = board_mm {
                let limit_nm = synth_geometry::mm_to_nm(board_mm);
                held.extend(
                    part_sizes
                        .iter()
                        .filter(|size| counts(**size))
                        .map(|size| (None, limit_nm, *size)),
                );
            }
            let mut below: Vec<(Option<&str>, i64, i64, usize)> = Vec::new();
            for (area, limit_nm, size) in held {
                if size >= limit_nm {
                    continue;
                }
                match below.iter_mut().find(|(known, ..)| *known == area) {
                    Some((_, _, least, items)) => {
                        *least = (*least).min(size);
                        *items += 1;
                    }
                    None => below.push((area, limit_nm, size, 1)),
                }
            }
            below.sort_by_key(|(area, ..)| {
                area.map_or(0, |name| {
                    1 + areas.iter().position(|area| area.name == name).unwrap_or(0)
                })
            });
            let kicad_rule = LIMIT_RULES
                .iter()
                .find(|(name, _)| *name == limit)
                .map_or("", |(_, key)| key);
            for (area, limit_nm, least, items) in below {
                let words = if area.is_some() {
                    area_words
                } else {
                    board_words
                };
                let mismatch = LimitMismatch {
                    limit: limit.to_string(),
                    kicad_rule: if area.is_some() { "" } else { kicad_rule }.to_string(),
                    stated_mm: synth_geometry::nm_to_mm(limit_nm),
                    found_mm: synth_geometry::nm_to_mm(least),
                    items,
                    what: words[usize::from(items != 1)].to_string(),
                    finding: finding.to_string(),
                    area: area.map(str::to_string),
                };
                let detail = match area {
                    None => {
                        let resolution = mismatch.override_line().map_or_else(
                            || "the measured ring has no positive width; correct the pad geometry before continuing".to_string(),
                            |line| format!(
                                "Either change it to `{}`, or keep it and write `{line}`",
                                mismatch.limit_line()
                            ),
                        );
                        format!(
                            "the board's own copper breaks the limit its project states: `{limit}` ({kicad_rule}) is {:.3} mm and {} {} below it, the smallest {:.3} mm. The stated limit was written unchanged. {resolution}",
                            mismatch.stated_mm, mismatch.items, mismatch.what, mismatch.found_mm
                        )
                    }
                    Some(area) => {
                        let resolution = if mismatch.found_mm > 0.0 {
                            format!(
                                "change it in the area to `{}` if the board is right",
                                mismatch.limit_line()
                            )
                        } else {
                            "the measured ring has no positive width; correct the via geometry before continuing".to_string()
                        };
                        format!(
                            "the board's own copper breaks the limit a rule states for area `{area}`: `{limit}` is {:.3} mm there and {} {} in the area below it, the smallest {:.3} mm. The stated limit was written unchanged; {resolution}",
                            mismatch.stated_mm, mismatch.items, mismatch.what, mismatch.found_mm
                        )
                    }
                };
                report.warn_in(&self.file, "W-SYNTH-KICAD-110", "limits", limit, detail);
                self.mismatches.push(mismatch);
            }
        }
    }

    /// Raise each class's via to the floor the board is held to, and report
    /// each one raised.
    ///
    /// The floor is the stated limits, except where the board's own copper
    /// already goes below one (see [`Self::check_limits_against`]): there the
    /// class is left as the designer had it, since whether the limit or the
    /// copper is right has not been decided, and raising the class would
    /// decide it.
    pub(crate) fn raise_class_vias(&mut self, report: &mut ImportReport) {
        let floor: Vec<(&'static str, f64)> = self
            .limits
            .iter()
            .map(|(name, stated)| {
                let used = self
                    .mismatches
                    .iter()
                    .find(|mismatch| mismatch.area.is_none() && mismatch.limit == *name)
                    .map_or(*stated, |mismatch| mismatch.found_mm);
                (*name, used)
            })
            .collect();
        let profile = limits_profile(&floor);
        let file = self.file.clone();
        for class in &mut self.classes {
            let Some(raised) =
                raise_via_to_process_floor(&profile, class.via_diameter_mm, class.via_drill_mm)
            else {
                continue;
            };
            report.warn_in(
                &file,
                "W-SYNTH-KICAD-103",
                "netclass",
                &class.name,
                format!(
                    "the netclass via geometry is below the `{}` process floor: `{}` uses {:.3} mm over a {:.3} mm drill, written as {:.3} mm over {:.3} mm",
                    raised.profile,
                    class.name,
                    raised.old_diameter_mm,
                    raised.old_drill_mm,
                    raised.diameter_mm,
                    raised.drill_mm
                ),
            );
            class.via_diameter_mm = Some(raised.diameter_mm);
            class.via_drill_mm = Some(raised.drill_mm);
        }
    }
}

/// The project's design rules Synth has a limit for: the limit's name and the
/// rule's key under `board.design_settings.rules`. KiCad has one ring minimum
/// for vias and for the holes of parts, so it is read as both of Synth's.
const LIMIT_RULES: [(&str, &str); 8] = [
    ("min_trace_width", "min_track_width"),
    ("min_clearance", "min_clearance"),
    ("min_via_diameter", "min_via_diameter"),
    ("min_drill", "min_through_hole_diameter"),
    ("min_annular_ring", "min_via_annular_width"),
    ("min_pth_annular_ring", "min_via_annular_width"),
    ("min_hole_clearance", "min_hole_clearance"),
    ("min_edge_clearance", "min_copper_edge_clearance"),
];

const MINIMUM_RULES: [(&str, &str); 2] = [
    ("microvia_diameter", "min_microvia_diameter"),
    ("microvia_drill", "min_microvia_drill"),
];

/// Design rules that bound copper or holes and have no limit in Synth. One
/// the project sets is reported, not dropped in silence.
const UNMAPPED_RULES: [&str; 2] = ["min_hole_to_hole", "min_connection"];

/// The board's own limits, exactly as its project states them. One that is
/// zero or absent is not a limit and is left to the default profile.
fn limits(project: &Value, file: &str, report: &mut ImportReport) -> Vec<(&'static str, f64)> {
    let rules = &project["board"]["design_settings"]["rules"];
    let stated = |key: &str| rules[key].as_f64().filter(|size| *size > 0.0);
    let out = LIMIT_RULES
        .iter()
        .filter_map(|(name, key)| stated(key).map(|size| (*name, size)))
        .collect();
    let unmapped: Vec<String> = UNMAPPED_RULES
        .iter()
        .filter_map(|key| stated(key).map(|size| format!("{key} {size:.3} mm")))
        .collect();
    if !unmapped.is_empty() {
        report.warn_in(
            file,
            "W-SYNTH-KICAD-103",
            "limits",
            "design rules",
            format!(
                "Synth has no limit for these design rules; they were not imported and stay in KiCad: {}",
                unmapped.join(", ")
            ),
        );
    }
    out
}

/// Microvia minima are supported by Synth's `minimum` statement, not by the
/// manufacturing `limits` block. Preserve the project's positive values as
/// source minimums so the KiCad export does not silently drop them.
fn minimums(project: &Value) -> Vec<(&'static str, f64)> {
    let rules = &project["board"]["design_settings"]["rules"];
    MINIMUM_RULES
        .iter()
        .filter_map(|(name, key)| {
            rules[*key]
                .as_f64()
                .filter(|size| *size > 0.0)
                .map(|size| (*name, size))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn board_edge_limits_and_microvia_minimums_are_retained_from_project_rules() {
        let project = serde_json::json!({
            "board": { "design_settings": { "rules": {
                "min_copper_edge_clearance": 0.5,
                "min_hole_clearance": 0.3,
                "min_through_hole_diameter": 0.1,
                "min_microvia_diameter": 0.2,
                "min_microvia_drill": 0.1
            }}}
        });
        let mut report = crate::project_import::ImportReport::empty(
            std::path::Path::new("board.kicad_pcb"),
            "board",
        );
        let limits = super::limits(&project, "board.kicad_pro", &mut report);
        assert_eq!(
            limits,
            [
                ("min_drill", 0.1),
                ("min_hole_clearance", 0.3),
                ("min_edge_clearance", 0.5),
            ]
        );
        assert_eq!(
            super::minimums(&project),
            [("microvia_diameter", 0.2), ("microvia_drill", 0.1)]
        );
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    fn classes_with(limits: Vec<(&'static str, f64)>) -> super::NetClasses {
        super::NetClasses {
            limits,
            classes: vec![super::ImportedNetClass {
                name: "Default".into(),
                trace_width_mm: Some(0.2),
                clearance_mm: Some(0.2),
                via_diameter_mm: Some(0.4),
                via_drill_mm: Some(0.2),
                plane_layers: Vec::new(),
                ground: false,
            }],
            ..Default::default()
        }
    }

    /// Vias of `(diameter, drill)` in a row along y = 5 mm, one every
    /// millimetre from x = 1 mm, and tracks of the given widths well away
    /// from them. Sizes in nm.
    fn copper(vias: &[(i64, i64)], tracks: &[i64]) -> super::CopperSizes {
        super::CopperSizes {
            vias: vias
                .iter()
                .zip(1_i64..)
                .map(|(&(diameter, drill), column)| super::ViaSize {
                    at: (column * 1_000_000, 5_000_000),
                    diameter,
                    drill,
                })
                .collect(),
            tracks: tracks
                .iter()
                .zip(1_i64..)
                .map(|(&width, row)| super::TrackSize {
                    path: vec![
                        (0, 20_000_000 + row * 1_000_000),
                        (9_000_000, 20_000_000 + row * 1_000_000),
                    ],
                    width,
                    layer: "F.Cu".to_string(),
                })
                .collect(),
            ..Default::default()
        }
    }

    /// A box from `(x1, y1)` to `(x2, y2)` mm with the limits given, in mm.
    fn area(
        name: &str,
        corners: (i64, i64, i64, i64),
        limits: &[(&str, f64)],
    ) -> synth_ir::LimitArea {
        let mm = |v: i64| synth_ir::Length(v * 1_000_000);
        let (x1, y1, x2, y2) = corners;
        let mut own = synth_ir::DesignLimits::default();
        for (limit, value) in limits {
            let stated = Some(synth_ir::Length(synth_geometry::mm_to_nm(*value)));
            match *limit {
                "min_trace_width" => own.min_trace_width = stated,
                "min_via_diameter" => own.min_via_diameter = stated,
                "min_drill" => own.min_drill = stated,
                _ => own.min_annular_ring = stated,
            }
        }
        synth_ir::LimitArea {
            name: name.to_string(),
            polygon: vec![
                (mm(x1), mm(y1)),
                (mm(x2), mm(y1)),
                (mm(x2), mm(y2)),
                (mm(x1), mm(y2)),
            ],
            layers: Vec::new(),
            limits: own,
            source_span: synth_diagnostics::Span::new(0, 0),
        }
    }

    /// Copper inside an area that states its own limit is held to that one:
    /// two 0.2 mm holes under a rule that allows 0.2 mm there break nothing,
    /// and the same hole outside the area still breaks the board's limit.
    #[test]
    fn copper_in_an_area_is_held_to_the_areas_limit() {
        let stated = vec![("min_via_diameter", 0.4), ("min_drill", 0.3)];
        let vias = [(400_000, 200_000), (400_000, 200_000), (400_000, 200_000)];
        let report =
            || crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");

        // Vias at x = 1, 2 and 3 mm; the area holds the first two.
        let under = area("underBGA", (0, 4, 2, 6), &[("min_drill", 0.2)]);
        let mut classes = classes_with(stated.clone());
        let mut said = report();
        classes.areas = vec![under];
        classes.check_limits_against(&copper(&vias, &[]), &mut said);
        let broken: Vec<(&str, Option<&str>, usize)> = classes
            .mismatches
            .iter()
            .map(|m| (m.limit.as_str(), m.area.as_deref(), m.items))
            .collect();
        assert_eq!(broken, [("min_drill", None, 1)]);

        // An area over all three: nothing is broken, and nothing is said.
        let over_all = area("underBGA", (0, 4, 4, 6), &[("min_drill", 0.2)]);
        let mut classes = classes_with(stated.clone());
        let mut said = report();
        classes.areas = vec![over_all];
        classes.check_limits_against(&copper(&vias, &[]), &mut said);
        assert!(classes.mismatches.is_empty(), "{:?}", classes.mismatches);
        assert!(said.diagnostics.is_empty(), "{:?}", said.diagnostics);

        // An area that states no hole of its own leaves the board's in force.
        let no_hole = area("underBGA", (0, 4, 4, 6), &[("min_trace_width", 0.1)]);
        let mut classes = classes_with(stated.clone());
        classes.areas = vec![no_hole];
        classes.check_limits_against(&copper(&vias, &[]), &mut report());
        assert_eq!(classes.mismatches.len(), 1);
        assert_eq!(classes.mismatches[0].items, 3);

        // An area stricter than the board is held too, and named.
        let strict = area("quiet", (0, 4, 4, 6), &[("min_via_diameter", 0.6)]);
        let mut classes = classes_with(vec![("min_via_diameter", 0.4)]);
        let mut said = report();
        classes.areas = vec![strict];
        classes.check_limits_against(&copper(&vias, &[]), &mut said);
        assert_eq!(classes.mismatches.len(), 1);
        assert_eq!(classes.mismatches[0].area.as_deref(), Some("quiet"));
        assert!(
            said.diagnostics[0].title.contains("for area `quiet`"),
            "{:?}",
            said.diagnostics
        );
    }

    /// An area's limit is for the vias and tracks in it. The hole of a part
    /// is held to the board's limit wherever the part stands, as the board
    /// check holds it, so an area over every via leaves the part holes, and
    /// only them, under the board's smallest hole.
    #[test]
    fn a_part_hole_is_held_to_the_boards_limit_whatever_area_it_is_in() {
        let mut classes = classes_with(vec![("min_drill", 0.3)]);
        let mut report =
            crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        classes.areas = vec![area("underBGA", (0, 4, 4, 6), &[("min_drill", 0.2)])];
        let mut sizes = copper(&[(400_000, 200_000), (400_000, 200_000)], &[]);
        sizes.pad_drills = vec![250_000, 400_000];
        classes.check_limits_against(&sizes, &mut report);

        assert_eq!(classes.limits, [("min_drill", 0.3)]);
        let broken: Vec<_> = classes
            .mismatches
            .iter()
            .map(|m| (m.area.as_deref(), m.found_mm, m.items, m.what.as_str()))
            .collect();
        assert_eq!(broken, [(None, 0.25, 1, "via or part hole")]);
    }

    /// A stated limit the board's own copper breaks is reported with what
    /// the board uses and how many items break it, and is not changed.
    #[test]
    fn a_limit_the_boards_copper_breaks_is_reported_and_left_as_stated() {
        let stated = vec![
            ("min_trace_width", 0.15),
            ("min_via_diameter", 0.4),
            ("min_drill", 0.3),
            ("min_annular_ring", 0.1),
        ];
        let mut classes = classes_with(stated.clone());
        let mut report =
            crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        classes.check_limits_against(
            &copper(
                &[(400_000, 200_000), (400_000, 200_000), (600_000, 300_000)],
                &[150_000, 200_000, 120_000],
            ),
            &mut report,
        );
        assert_eq!(classes.limits, stated);
        let broken: Vec<(&str, f64, usize)> = classes
            .mismatches
            .iter()
            .map(|m| (m.limit.as_str(), m.found_mm, m.items))
            .collect();
        assert_eq!(
            broken,
            [("min_trace_width", 0.12, 1), ("min_drill", 0.2, 2)]
        );
        let drill = &classes.mismatches[1];
        assert_eq!(drill.limit_line(), "min_drill 0.2mm");
        assert_eq!(
            drill.override_line().as_deref(),
            Some(
                "override \"drill_out_of_range\" \"min_drill 0.2mm\" \"<why the board is right>\""
            )
        );
        let warned: Vec<&str> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "W-SYNTH-KICAD-110")
            .map(|d| d.title.as_str())
            .collect();
        assert_eq!(warned.len(), 2, "{warned:?}");
        assert!(
            warned[1].contains("2 vias or part holes below it, the smallest 0.200 mm"),
            "{warned:?}"
        );

        // The class the board's copper bears out is left as read: raising it
        // would choose the stated limit over the copper.
        classes.raise_class_vias(&mut report);
        assert_eq!(classes.classes[0].via_drill_mm, Some(0.2));
        assert_eq!(classes.classes[0].via_diameter_mm, Some(0.4));
    }

    #[test]
    fn part_hole_and_pth_ring_mismatches_keep_their_specific_limits() {
        let stated = vec![("min_drill", 0.3), ("min_pth_annular_ring", 0.15)];
        let mut classes = classes_with(stated.clone());
        let mut report =
            crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        classes.check_limits_against(
            &super::CopperSizes {
                pad_drills: vec![200_000, 250_000],
                pth_pad_rings: vec![100_000],
                ..Default::default()
            },
            &mut report,
        );

        assert_eq!(classes.limits, stated);
        assert_eq!(
            classes
                .mismatches
                .iter()
                .map(|mismatch| (mismatch.limit.as_str(), mismatch.found_mm, mismatch.items))
                .collect::<Vec<_>>(),
            [("min_drill", 0.2, 2), ("min_pth_annular_ring", 0.1, 1)]
        );
        assert_eq!(
            classes.mismatches[1].override_line().as_deref(),
            Some(
                "override \"annular_width\" \"min_pth_annular_ring 0.1mm\" \"<why the board is right>\""
            )
        );
        assert_eq!(
            report
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.code == "W-SYNTH-KICAD-110")
                .count(),
            2
        );
    }

    #[test]
    fn a_zero_width_pth_ring_is_reported_without_an_unusable_override() {
        let mut classes = classes_with(vec![("min_pth_annular_ring", 0.1)]);
        let mut report =
            crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        classes.check_limits_against(
            &super::CopperSizes {
                pth_pad_rings: vec![0],
                ..Default::default()
            },
            &mut report,
        );

        assert_eq!(classes.mismatches.len(), 1);
        assert_eq!(classes.mismatches[0].found_mm, 0.0);
        assert!(classes.mismatches[0].override_line().is_none());
        assert!(
            report.diagnostics[0]
                .title
                .contains("correct the pad geometry")
        );
    }

    /// With no copper under the stated limit, a class below it is raised to
    /// it, and that is reported.
    #[test]
    fn a_class_below_a_limit_no_copper_breaks_is_raised() {
        let mut classes = classes_with(vec![("min_drill", 0.3), ("min_annular_ring", 0.1)]);
        let mut report =
            crate::project_import::ImportReport::empty(std::path::Path::new("b.kicad_pcb"), "b");
        classes.check_limits_against(&super::CopperSizes::default(), &mut report);
        assert!(classes.mismatches.is_empty());
        classes.raise_class_vias(&mut report);
        assert_eq!(classes.classes[0].via_drill_mm, Some(0.3));
        assert_eq!(classes.classes[0].via_diameter_mm, Some(0.5));
    }

    /// The floor a class's via is raised to is the project's own, where it
    /// states one: a 0.4 mm via over a 0.2 mm hole is left as read on a
    /// project whose rules allow it, and raised on one that says nothing.
    #[test]
    fn a_class_via_is_judged_by_the_projects_own_limits() {
        let own = super::limits_profile(&[("min_via_diameter", 0.4), ("min_annular_ring", 0.1)]);
        assert!(super::raise_via_to_process_floor(&own, Some(0.4), Some(0.2)).is_none());
        let default = super::limits_profile(&[]);
        let raised = super::raise_via_to_process_floor(&default, Some(0.4), Some(0.2))
            .expect("under the default ring");
        assert!(
            (raised.diameter_mm - 0.45).abs() < 1e-9,
            "{}",
            raised.diameter_mm
        );
    }

    use super::pattern_names;

    #[test]
    fn a_pattern_covers_the_whole_net_name() {
        assert!(pattern_names("+12V", "+12V"));
        assert!(!pattern_names("+12V", "+12V_IN"));
        assert!(pattern_names("USB_*", "USB_DP"));
        assert!(pattern_names("*_P", "/eth/TX_P"));
        assert!(pattern_names("*a*b", "xaab"));
        assert!(!pattern_names("D?", "D10"));
        assert!(pattern_names("D?*", "D10"));
    }
}
