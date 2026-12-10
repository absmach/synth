// SPDX-License-Identifier: Apache-2.0

//! What an assembly house reads from a board: which way round each part goes,
//! and whether the placement file its machine follows agrees with the board.
//!
//! Two checks, both read from the `.kicad_pcb` the fab receives:
//!
//! - **The polarity mark** (`E-SYNTH-ASSY-001`). A part whose pads look the
//!   same after a quarter or half turn can be put down that way round: the
//!   pads give no hint. When such a turn would put a different pin on a pad
//!   (an IC, a diode, an LED, a polarised capacitor), the silkscreen must
//!   show which way is right. It does if the silk, turned the same way, no
//!   longer lands on itself. Silk the fab clears from the pads does not count.
//! - **The placement file** (`E-SYNTH-ASSY-002`, `E-SYNTH-ASSY-003`). Each row
//!   must name a part on the board, on its side, at its angle (KiCad's own
//!   position-file convention, plus any reviewed assembler correction), and
//!   where its pads are. A turn that maps the pads onto pads of the same pin
//!   (a resistor turned half way) is harmless and is not reported.
//!
//! Each part also comes out with what a preview needs: its pads' box, its
//! pin 1, and where the placement file would put that pin.

// Board coordinates are far below f64's 52-bit mantissa (a 100 mm board spans
// 1e8 nm), so the maths here loses nothing converting i64 to f64.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::pcb_read::{Footprint, NM_PER_MM, Pad, PcbBoard, Point};

/// How far apart two pads, or two silk lines, may be and still count as the
/// same place: what an eye can tell apart at the machine.
const SAME_PLACE_MM: f64 = 0.2;
/// Silk drawn this close to a pad's copper is cleared by the fab.
const SILK_CLEARED_MM: f64 = 0.05;
/// Silk is sampled every this many millimetres.
const SILK_STEP_MM: f64 = 0.05;
/// A placement row may sit this far from its part and still be right.
const PLACED_WITHIN_MM: f64 = 0.25;

/// What the checks found, and each part as a preview draws it.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub parts: Vec<Part>,
    pub findings: Vec<Finding>,
    /// The parts a machine places that the placement file leaves out: hand
    /// soldered, or forgotten. Empty when no placement file was given.
    pub unplaced: Vec<String>,
    /// How the placement file's coordinates map onto the board's: KiCad
    /// writes its position file with y pointing up, from its own origin.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<Frame>,
}

/// A part, in board millimetres (y down).
#[derive(Debug, Clone, Serialize)]
pub struct Part {
    pub reference: String,
    pub footprint: String,
    /// `top` or `bottom`.
    pub side: &'static str,
    /// The footprint's origin and angle, as the board file writes them.
    pub at: [f64; 2],
    pub angle: f64,
    /// The middle of its pads, and their box in the footprint's own frame.
    pub center: [f64; 2],
    pub size: [f64; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin1: Option<[f64; 2]>,
    /// Whether a turn would put a different pin on a pad: `fixed` when the
    /// pads only fit one way, `marked` when the silk shows which, `unmarked`
    /// when nothing does, `any` when every way round is the same part.
    pub orientation: Orientation,
    /// Where the placement file puts the part, if it lists it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placed: Option<Placed>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Any,
    Fixed,
    Marked,
    Unmarked,
}

/// A placement row, in board millimetres.
#[derive(Debug, Clone, Serialize)]
pub struct Placed {
    pub center: [f64; 2],
    pub rotation: f64,
    pub side: &'static str,
    /// How far the row sits from the part, in millimetres.
    pub off: f64,
    /// How far the machine would turn the part from the board's angle,
    /// in degrees (counter-clockwise), once a harmless turn is set aside.
    pub turned: f64,
    /// Where the machine puts pin 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pin1: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Frame {
    /// `1` when the file's y points down like the board's, `-1` when up.
    pub y: i8,
    /// Added to a row's (x, y·`y`) to reach the board, in millimetres.
    pub offset: [f64; 2],
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub reference: String,
    pub message: String,
}

/// A row of a placement file.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub designator: String,
    pub x_mm: f64,
    pub y_mm: f64,
    pub rotation: f64,
    pub bottom: bool,
}

/// Read a placement file: KiCad's, JLCPCB's or any CSV whose header names a
/// designator, an x, a y, a rotation and a side, in any order. Values may
/// carry `mm`. Rows the header cannot be matched to are an error.
///
/// # Errors
///
/// When the header lacks one of the five columns or a row's number is not a
/// number.
pub fn read_placement(text: &str) -> Result<Vec<Row>, String> {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header: Vec<String> = csv_fields(lines.next().ok_or("the placement file is empty")?)
        .iter()
        .map(|field| field.trim().to_ascii_lowercase().replace([' ', '_'], ""))
        .collect();
    let column = |names: &[&str]| {
        header
            .iter()
            .position(|field| names.contains(&field.as_str()))
            .ok_or_else(|| format!("no `{}` column in the placement file", names[0]))
    };
    let designator = column(&["designator", "ref", "reference", "refdes"])?;
    let x = column(&["midx", "posx", "x", "centerx"])?;
    let y = column(&["midy", "posy", "y", "centery"])?;
    let rotation = column(&["rotation", "rot", "angle"])?;
    let side = column(&["layer", "side"])?;
    let number = |fields: &[String], at: usize, what: &str| {
        let text = fields.get(at).map_or("", |field| field.trim());
        text.trim_end_matches("mm")
            .trim()
            .parse::<f64>()
            .map_err(|_| format!("`{text}` is not a {what}"))
    };
    lines
        .map(|line| {
            let fields = csv_fields(line);
            Ok(Row {
                designator: fields.get(designator).map_or("", |f| f.trim()).to_string(),
                x_mm: number(&fields, x, "position")?,
                y_mm: number(&fields, y, "position")?,
                rotation: number(&fields, rotation, "rotation")?,
                bottom: fields.get(side).is_some_and(|side| {
                    let side = side.trim().to_ascii_lowercase();
                    side.starts_with('b')
                }),
            })
        })
        .collect()
}

fn csv_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                fields.last_mut().expect("one field").push('"');
            }
            '"' => quoted = !quoted,
            ',' if !quoted => fields.push(String::new()),
            _ => fields.last_mut().expect("one field").push(c),
        }
    }
    fields
}

/// Check `board`: each part's polarity mark, and, given its placement file's
/// rows, that they agree with it. `corrections` are reviewed assembler
/// rotations by reference, added to the board's angle the way the placement
/// writer adds them.
#[must_use]
pub fn check(
    board: &PcbBoard,
    rows: Option<&[Row]>,
    corrections: &BTreeMap<String, f64>,
) -> Report {
    let mut findings = Vec::new();
    let mut parts: Vec<(Part, Shape)> = board
        .footprints
        .iter()
        .filter(|footprint| !footprint.reference.is_empty())
        .map(|footprint| {
            let shape = Shape::of(footprint);
            let part = shape.part(footprint);
            if part.orientation == Orientation::Unmarked {
                findings.push(Finding {
                    code: "E-SYNTH-ASSY-001",
                    reference: part.reference.clone(),
                    message: format!(
                        "{} looks the same turned {}°, and its silkscreen does not show which way \
                         is right: the machine or the person placing it can put it down the wrong \
                         way round. Draw a mark at pin 1 (a dot, a chamfer or a line) where the \
                         fab will print it, clear of the pads.",
                        part.reference,
                        shape.wrong_turns.first().copied().unwrap_or(180),
                    ),
                });
            }
            (part, shape)
        })
        .collect();
    let mut unplaced = Vec::new();
    let mut frame = None;
    if let Some(rows) = rows {
        let fit = Frame::fit(rows, &parts);
        let by_reference: BTreeMap<String, usize> = parts
            .iter()
            .enumerate()
            .map(|(at, (part, _))| (part.reference.clone(), at))
            .collect();
        let mut seen = BTreeSet::new();
        for row in rows {
            let Some(&at) = by_reference.get(row.designator.as_str()) else {
                findings.push(Finding {
                    code: "E-SYNTH-ASSY-003",
                    reference: row.designator.clone(),
                    message: format!(
                        "The placement file places {}, which is not on the board.",
                        row.designator
                    ),
                });
                continue;
            };
            seen.insert(at);
            let (part, shape) = &mut parts[at];
            let correction = corrections.get(&part.reference).copied().unwrap_or(0.0);
            let placed = fit.place(row, part, shape, correction);
            for problem in disagreements(part, &placed, correction) {
                findings.push(Finding {
                    code: "E-SYNTH-ASSY-002",
                    reference: part.reference.clone(),
                    message: problem,
                });
            }
            part.placed = Some(placed);
        }
        for (at, (part, shape)) in parts.iter().enumerate() {
            if !seen.contains(&at) && shape.machine_placed {
                unplaced.push(part.reference.clone());
            }
        }
        frame = Some(fit);
    }
    Report {
        parts: parts.into_iter().map(|(part, _)| part).collect(),
        findings,
        unplaced,
        frame,
    }
}

/// A footprint's pads and silk in its own frame, centred on its pads.
struct Shape {
    /// The middle of the numbered pads, on the board.
    center: Point,
    angle: f64,
    pads: Vec<LocalPad>,
    silk: Vec<(f64, f64)>,
    /// Quarter turns (90, 180, 270) that land the pads on themselves.
    turns: Vec<u16>,
    /// Those of them that put a different pin on a pad.
    wrong_turns: Vec<u16>,
    /// Those of the wrong turns the pads' own shapes tell apart: a square
    /// pad 1 among round ones.
    shaped_turns: Vec<u16>,
    machine_placed: bool,
    polarized: bool,
}

#[derive(Debug, Clone)]
struct LocalPad {
    number: String,
    at: (f64, f64),
    extent: (f64, f64),
    shape: String,
}

impl Shape {
    fn of(footprint: &Footprint) -> Self {
        let numbered: Vec<&Pad> = footprint
            .pads
            .iter()
            .filter(|pad| !pad.number.is_empty())
            .collect();
        // A part with no numbered pad (a standoff, a logo) sits at its
        // origin and goes any way round.
        let count = numbered.len().max(1) as f64;
        let center = if numbered.is_empty() {
            footprint.at
        } else {
            Point::new(
                (numbered.iter().map(|pad| pad.at.x_nm as f64).sum::<f64>() / count).round() as i64,
                (numbered.iter().map(|pad| pad.at.y_nm as f64).sum::<f64>() / count).round() as i64,
            )
        };
        let angle = footprint.rotation_deg;
        let local = |p: Point| to_local(p, center, angle);
        let pads: Vec<LocalPad> = numbered
            .iter()
            .map(|pad| {
                let (w, h) = (
                    pad.size_nm.0 as f64 / NM_PER_MM,
                    pad.size_nm.1 as f64 / NM_PER_MM,
                );
                let across = ((pad.angle_deg - angle).rem_euclid(180.0) - 90.0).abs() < 45.0;
                LocalPad {
                    number: pad.number.clone(),
                    at: local(pad.at),
                    extent: if across { (h, w) } else { (w, h) },
                    shape: if pad.shape == "roundrect" {
                        format!("roundrect {}", pad.corner_ratio)
                    } else {
                        pad.shape.clone()
                    },
                }
            })
            .collect();
        let silk = printed_silk(footprint, center, angle);
        let polarized = polarized(footprint);
        let distinct: BTreeSet<&str> = pads.iter().map(|pad| pad.number.as_str()).collect();
        let mut turns = Vec::new();
        let mut wrong_turns = Vec::new();
        let mut shaped_turns = Vec::new();
        for turn in [180_u16, 90, 270] {
            let Some(landing) = lands_on_itself(&pads, turn) else {
                continue;
            };
            turns.push(turn);
            if landing.swaps && (distinct.len() > 2 || polarized) {
                wrong_turns.push(turn);
                if landing.reshapes {
                    shaped_turns.push(turn);
                }
            }
        }
        let attributes = attributes(&footprint.source);
        Self {
            center,
            angle,
            pads,
            silk,
            turns,
            wrong_turns,
            shaped_turns,
            machine_placed: !footprint.dnp
                && !attributes.contains("exclude_from_pos_files")
                && !attributes.contains("board_only"),
            polarized,
        }
    }

    fn part(&self, footprint: &Footprint) -> Part {
        let (min, max) = if self.pads.is_empty() {
            ((0.0, 0.0), (0.0, 0.0))
        } else {
            self.pads.iter().fold(
                ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN)),
                |(min, max), pad| {
                    let (hw, hh) = (pad.extent.0 / 2.0, pad.extent.1 / 2.0);
                    (
                        (min.0.min(pad.at.0 - hw), min.1.min(pad.at.1 - hh)),
                        (max.0.max(pad.at.0 + hw), max.1.max(pad.at.1 + hh)),
                    )
                },
            )
        };
        let pin1 = first_pin(&footprint.pads).map(|pad| mm(pad.at));
        let orientation = if self.wrong_turns.is_empty() {
            if self.turns.is_empty() && (self.polarized || self.distinct() > 2) {
                Orientation::Fixed
            } else {
                Orientation::Any
            }
        } else if self.wrong_turns.iter().any(|turn| {
            !self.shaped_turns.contains(turn)
                && (self.silk.is_empty() || looks_the_same(&self.silk, *turn))
        }) {
            Orientation::Unmarked
        } else {
            Orientation::Marked
        };
        Part {
            reference: footprint.reference.clone(),
            footprint: footprint.lib_id.clone(),
            side: if footprint.layer.starts_with('B') {
                "bottom"
            } else {
                "top"
            },
            at: mm(footprint.at),
            angle: round3(self.angle.rem_euclid(360.0)),
            center: mm(self.center),
            size: [round3(max.0 - min.0), round3(max.1 - min.1)],
            pin1,
            orientation,
            placed: None,
        }
    }

    fn distinct(&self) -> usize {
        self.pads
            .iter()
            .map(|pad| pad.number.as_str())
            .collect::<BTreeSet<_>>()
            .len()
    }
}

/// What the placement row gets wrong about the part.
fn disagreements(part: &Part, placed: &Placed, correction: f64) -> Vec<String> {
    let mut problems = Vec::new();
    if placed.side != part.side {
        problems.push(format!(
            "The placement file puts {} on the {}, but it is on the {} of the board.",
            part.reference, placed.side, part.side
        ));
    }
    if placed.turned.abs() > 0.5 {
        let corrected = if correction == 0.0 {
            String::new()
        } else {
            format!(" (after its {correction}° assembler correction)")
        };
        problems.push(format!(
            "The placement file turns {} {}° from the board{corrected}: its pins would land \
             on the wrong pads. The board has it at {}°, the file at {}°.",
            part.reference,
            round3(placed.turned),
            part.angle,
            round3(placed.rotation),
        ));
    }
    if placed.off > PLACED_WITHIN_MM {
        problems.push(format!(
            "The placement file puts {} {:.2} mm from its pads.",
            part.reference, placed.off
        ));
    }
    problems
}

impl Frame {
    /// The y direction and offset that best map the rows onto the parts:
    /// the median of each row's distance to its part, tried with y down and
    /// with y up.
    fn fit(rows: &[Row], parts: &[(Part, Shape)]) -> Self {
        let by_reference: BTreeMap<&str, &Part> = parts
            .iter()
            .map(|(part, _)| (part.reference.as_str(), part))
            .collect();
        let mut best: Option<(f64, Frame)> = None;
        for y in [-1_i8, 1] {
            let pairs: Vec<(&Row, &Part)> = rows
                .iter()
                .filter_map(|row| Some((row, *by_reference.get(row.designator.as_str())?)))
                .collect();
            let median = |values: Vec<f64>| {
                let mut values = values;
                values.sort_by(f64::total_cmp);
                values.get(values.len() / 2).copied().unwrap_or(0.0)
            };
            let offset = [
                median(
                    pairs
                        .iter()
                        .map(|(row, part)| part.at[0] - row.x_mm)
                        .collect(),
                ),
                median(
                    pairs
                        .iter()
                        .map(|(row, part)| part.at[1] - f64::from(y) * row.y_mm)
                        .collect(),
                ),
            ];
            let frame = Frame { y, offset };
            let spread: f64 = pairs
                .iter()
                .map(|(row, part)| frame.distance(row, part))
                .sum();
            if best.as_ref().is_none_or(|(least, _)| spread < *least) {
                best = Some((spread, frame));
            }
        }
        best.map_or(
            Frame {
                y: 1,
                offset: [0.0, 0.0],
            },
            |(_, frame)| frame,
        )
    }

    fn to_board(&self, row: &Row) -> [f64; 2] {
        [
            row.x_mm + self.offset[0],
            f64::from(self.y) * row.y_mm + self.offset[1],
        ]
    }

    /// How far the row sits from the part's origin or the middle of its
    /// pads, whichever is nearer: a position file may name either.
    fn distance(&self, row: &Row, part: &Part) -> f64 {
        let at = self.to_board(row);
        let from = |p: [f64; 2]| (at[0] - p[0]).hypot(at[1] - p[1]);
        from(part.at).min(from(part.center))
    }

    fn place(&self, row: &Row, part: &Part, shape: &Shape, correction: f64) -> Placed {
        let at = self.to_board(row);
        let mut turned = (row.rotation - correction - part.angle).rem_euclid(360.0);
        if (turned - 360.0).abs() < 0.5 {
            turned = 0.0;
        }
        // A turn the pads cannot tell from none puts every pin where it
        // belongs: a resistor half way round is the same resistor.
        if shape.turns.iter().any(|&turn| {
            (turned - f64::from(turn)).abs() < 0.5 && !shape.wrong_turns.contains(&turn)
        }) {
            turned = 0.0;
        }
        if turned > 180.0 {
            turned -= 360.0;
        }
        // Where the part sits as the machine sees it: the row may name the
        // footprint's origin rather than the middle of its pads.
        let center = if (at[0] - part.at[0]).hypot(at[1] - part.at[1])
            < (at[0] - part.center[0]).hypot(at[1] - part.center[1])
        {
            [
                at[0] + part.center[0] - part.at[0],
                at[1] + part.center[1] - part.at[1],
            ]
        } else {
            at
        };
        let pin1 = part.pin1.map(|pin| {
            let (x, y) = (pin[0] - part.center[0], pin[1] - part.center[1]);
            let (sin, cos) = turned.to_radians().sin_cos();
            [
                round3(center[0] + x * cos + y * sin),
                round3(center[1] + y * cos - x * sin),
            ]
        });
        Placed {
            center: [round3(center[0]), round3(center[1])],
            rotation: round3(row.rotation),
            side: if row.bottom { "bottom" } else { "top" },
            off: round3(self.distance(row, part)),
            turned: round3(turned),
            pin1,
        }
    }
}

/// The silk the fab prints on a footprint's own side, sampled, in its frame
/// about `center`: what is drawn on the pads is cleared and left out.
fn printed_silk(footprint: &Footprint, center: Point, angle: f64) -> Vec<(f64, f64)> {
    let local = |p: Point| to_local(p, center, angle);
    let silk_layer = if footprint.layer.starts_with('B') {
        "B.SilkS"
    } else {
        "F.SilkS"
    };
    let cleared = |p: Point| {
        footprint.pads.iter().any(|pad| {
            pad.layers
                .iter()
                .any(|layer| layer.ends_with(".Cu") || layer == "*.Cu")
                && pad.copper_distance_nm(p) / NM_PER_MM
                    < SILK_CLEARED_MM + pad.solder_mask_margin_nm as f64 / NM_PER_MM
        })
    };
    let mut silk = Vec::new();
    for shape in footprint
        .silk
        .iter()
        .filter(|shape| shape.layer == silk_layer)
    {
        for &(a, b) in &shape.strokes {
            sample(a, b, &mut |p| {
                if !cleared(p) {
                    silk.push(local(p));
                }
            });
        }
        for (at, &a) in shape.fill.iter().enumerate() {
            let b = shape.fill[(at + 1) % shape.fill.len()];
            sample(a, b, &mut |p| {
                if !cleared(p) {
                    silk.push(local(p));
                }
            });
        }
    }
    silk
}

/// Where a turn lands a footprint's pads, when each lands on a pad of the
/// same size.
struct Landing {
    /// Some pad lands on another pin's pad.
    swaps: bool,
    /// Some pad lands on a pad of another shape.
    reshapes: bool,
}

/// Whether turning the pads by `turn` degrees lands each on a pad of the same
/// size, and if so whether some land on a pad of another pin or shape.
fn lands_on_itself(pads: &[LocalPad], turn: u16) -> Option<Landing> {
    let mut swaps = false;
    let mut reshapes = false;
    for pad in pads {
        let at = turned(pad.at, turn);
        let extent = if turn == 180 {
            pad.extent
        } else {
            (pad.extent.1, pad.extent.0)
        };
        let other = pads.iter().find(|other| {
            (other.at.0 - at.0).hypot(other.at.1 - at.1) < SAME_PLACE_MM
                && (other.extent.0 - extent.0).abs() < SAME_PLACE_MM / 4.0
                && (other.extent.1 - extent.1).abs() < SAME_PLACE_MM / 4.0
        })?;
        swaps |= other.number != pad.number;
        reshapes |= other.shape != pad.shape;
    }
    Some(Landing { swaps, reshapes })
}

/// Whether the silk, turned by `turn`, falls on itself: no line of it is
/// further than an eye can tell from a line of the other.
fn looks_the_same(silk: &[(f64, f64)], turn: u16) -> bool {
    let near = |p: (f64, f64), of: &[(f64, f64)]| {
        of.iter()
            .any(|q| (p.0 - q.0).hypot(p.1 - q.1) < SAME_PLACE_MM)
    };
    let moved: Vec<(f64, f64)> = silk.iter().map(|&p| turned(p, turn)).collect();
    moved.iter().all(|&p| near(p, silk)) && silk.iter().all(|&p| near(p, &moved))
}

/// `p` turned counter-clockwise on screen (y down) by a quarter-turn multiple.
fn turned((x, y): (f64, f64), turn: u16) -> (f64, f64) {
    match turn {
        90 => (y, -x),
        180 => (-x, -y),
        270 => (-y, x),
        _ => (x, y),
    }
}

/// A board point in the frame of a footprint turned `angle` degrees about
/// `center`: the inverse of the reader's placement.
fn to_local(p: Point, center: Point, angle: f64) -> (f64, f64) {
    let (sin, cos) = angle.to_radians().sin_cos();
    let (dx, dy) = (
        (p.x_nm - center.x_nm) as f64 / NM_PER_MM,
        (p.y_nm - center.y_nm) as f64 / NM_PER_MM,
    );
    (dx * cos - dy * sin, dx * sin + dy * cos)
}

fn sample(a: Point, b: Point, each: &mut impl FnMut(Point)) {
    let length = ((b.x_nm - a.x_nm) as f64).hypot((b.y_nm - a.y_nm) as f64) / NM_PER_MM;
    let steps = (length / SILK_STEP_MM).ceil().max(1.0) as usize;
    for step in 0..=steps {
        let t = step as f64 / steps as f64;
        each(Point::new(
            a.x_nm + ((b.x_nm - a.x_nm) as f64 * t).round() as i64,
            a.y_nm + ((b.y_nm - a.y_nm) as f64 * t).round() as i64,
        ));
    }
}

/// A two-pad part that only works one way round: a diode, an LED, a
/// polarised capacitor, a battery or a buzzer, by KiCad's library names or
/// by a reference designator for one.
fn polarized(footprint: &Footprint) -> bool {
    let (library, name) = footprint
        .lib_id
        .split_once(':')
        .unwrap_or(("", footprint.lib_id.as_str()));
    let prefix: String = footprint
        .reference
        .chars()
        .take_while(char::is_ascii_alphabetic)
        .collect();
    ["LED", "Diode", "Battery", "Buzzer", "Capacitor_Tantalum"]
        .iter()
        .any(|lib| library.starts_with(lib))
        || ["CP_", "D_", "LED_", "C_Polarized", "BatteryHolder"]
            .iter()
            .any(|start| name.starts_with(start))
        || matches!(prefix.as_str(), "D" | "LED" | "BT" | "CR")
        || footprint
            .pads
            .iter()
            .any(|pad| matches!(pad.number.as_str(), "A" | "K" | "+" | "-"))
}

fn first_pin(pads: &[Pad]) -> Option<&Pad> {
    pads.iter()
        .find(|pad| pad.number == "1")
        .or_else(|| pads.iter().find(|pad| pad.number == "A1"))
        .or_else(|| pads.iter().find(|pad| pad.number == "K"))
        .or_else(|| pads.iter().find(|pad| pad.number == "+"))
}

/// The flags of a footprint's `(attr ...)`, read from its own text.
fn attributes(source: &str) -> BTreeSet<String> {
    let Some(start) = source.find("(attr") else {
        return BTreeSet::new();
    };
    let rest = &source[start + "(attr".len()..];
    rest[..rest.find(')').unwrap_or(rest.len())]
        .split_whitespace()
        .map(ToString::to_string)
        .collect()
}

fn mm(p: Point) -> [f64; 2] {
    [
        round3(p.x_nm as f64 / NM_PER_MM),
        round3(p.y_nm as f64 / NM_PER_MM),
    ]
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A board of one footprint: `pads` and `silk` in its own frame.
    fn board(reference: &str, lib_id: &str, at: &str, layer: &str, body: &str) -> PcbBoard {
        PcbBoard::parse(&format!(
            r#"(kicad_pcb (version 20240108) (generator "test")
              (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (37 "F.SilkS" user) (36 "B.SilkS" user))
              (footprint "{lib_id}" (layer "{layer}") (at {at})
                (property "Reference" "{reference}" (at 0 0) (layer "F.SilkS"))
                {body}))"#
        ))
        .expect("parses")
    }

    fn pads_0603(angle: &str) -> String {
        format!(
            r#"(pad "1" smd roundrect (at -0.8 0 {angle}) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
               (pad "2" smd roundrect (at 0.8 0 {angle}) (size 0.8 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))"#
        )
    }

    /// The silk KiCad draws above and below a 0603 part, and nothing else.
    const PLAIN: &str = r#"(fp_line (start -1.5 -0.7) (end 1.5 -0.7) (stroke (width 0.12)) (layer "F.SilkS"))
        (fp_line (start -1.5 0.7) (end 1.5 0.7) (stroke (width 0.12)) (layer "F.SilkS"))"#;
    /// The same, with the line KiCad draws past an LED's cathode, pad 1.
    const CATHODE: &str = r#"(fp_line (start 0.9 -0.7) (end -1.5 -0.7) (stroke (width 0.12)) (layer "F.SilkS"))
        (fp_line (start -1.5 -0.7) (end -1.5 0.7) (stroke (width 0.12)) (layer "F.SilkS"))
        (fp_line (start -1.5 0.7) (end 0.9 0.7) (stroke (width 0.12)) (layer "F.SilkS"))"#;

    fn only(board: &PcbBoard) -> Part {
        let report = check(board, None, &BTreeMap::new());
        report.parts.into_iter().next().expect("one part")
    }

    #[test]
    fn a_resistor_goes_either_way_round() {
        let part = only(&board(
            "R1",
            "Resistor_SMD:R_0603_1608Metric",
            "10 10",
            "F.Cu",
            &(pads_0603("") + PLAIN),
        ));
        assert_eq!(part.orientation, Orientation::Any);
    }

    #[test]
    fn an_led_needs_a_mark_at_its_cathode() {
        let plain = board(
            "D1",
            "LED_SMD:LED_0603_1608Metric",
            "10 10",
            "F.Cu",
            &(pads_0603("") + PLAIN),
        );
        let report = check(&plain, None, &BTreeMap::new());
        assert_eq!(report.parts[0].orientation, Orientation::Unmarked);
        assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
        assert_eq!(report.findings[0].code, "E-SYNTH-ASSY-001");
        assert!(
            report.findings[0]
                .message
                .contains("D1 looks the same turned 180°")
        );

        let marked = board(
            "D1",
            "LED_SMD:LED_0603_1608Metric",
            "10 10 90",
            "F.Cu",
            &(pads_0603("90") + CATHODE),
        );
        let part = only(&marked);
        assert_eq!(part.orientation, Orientation::Marked);
        // Turned 90° on the board, pad 1 sits below the middle (y down).
        assert_eq!(part.pin1, Some([10.0, 10.8]));
    }

    /// A mark drawn on a pad is cleared by the fab, so it marks nothing.
    #[test]
    fn a_mark_on_a_pad_does_not_count() {
        let on_the_pad =
            r#"(fp_circle (center -0.8 0) (end -0.6 0) (stroke (width 0.12)) (layer "F.SilkS"))"#;
        let part = only(&board(
            "D1",
            "Diode_SMD:D_0603_1608Metric",
            "10 10",
            "F.Cu",
            &(pads_0603("") + PLAIN + on_the_pad),
        ));
        assert_eq!(part.orientation, Orientation::Unmarked);
    }

    fn soic8(silk: &str) -> String {
        use std::fmt::Write as _;
        let mut body = String::new();
        for pin in 1..=4 {
            let y = -1.905 + 1.27 * f64::from(pin - 1);
            let _ = write!(
                body,
                r#"(pad "{pin}" smd rect (at -2.7 {y}) (size 1.5 0.6) (layers "F.Cu"))(pad "{}" smd rect (at 2.7 {}) (size 1.5 0.6) (layers "F.Cu"))"#,
                9 - pin,
                -y
            );
        }
        body + silk
    }

    const BOX: &str =
        r#"(fp_rect (start -1.8 -2.5) (end 1.8 2.5) (stroke (width 0.12)) (layer "F.SilkS"))"#;

    #[test]
    fn an_ic_whose_outline_is_the_same_both_ways_is_unmarked() {
        let part = only(&board(
            "U1",
            "Package_SO:SOIC-8",
            "20 20",
            "F.Cu",
            &soic8(BOX),
        ));
        assert_eq!(part.orientation, Orientation::Unmarked);
        let dot = r#"(fp_circle (center -1.4 -2.0) (end -1.25 -2.0) (stroke (width 0.12)) (layer "F.SilkS"))"#;
        let part = only(&board(
            "U1",
            "Package_SO:SOIC-8",
            "20 20",
            "F.Cu",
            &(soic8(BOX) + dot),
        ));
        assert_eq!(part.orientation, Orientation::Marked);
    }

    /// Silk on the other side is not seen by whoever places this side.
    #[test]
    fn a_mark_on_the_other_side_does_not_count() {
        let dot = r#"(fp_circle (center -1.4 -2.0) (end -1.25 -2.0) (stroke (width 0.12)) (layer "B.SilkS"))"#;
        let part = only(&board(
            "U1",
            "Package_SO:SOIC-8",
            "20 20",
            "F.Cu",
            &(soic8(BOX) + dot),
        ));
        assert_eq!(part.orientation, Orientation::Unmarked);
    }

    /// A square pad 1 among round ones shows the way, as on a pin header.
    #[test]
    fn a_square_pad_one_is_a_mark() {
        let header = |first: &str| {
            format!(
                r#"(pad "1" thru_hole {first} (at 0 0) (size 1.7 1.7) (drill 1) (layers "*.Cu"))
                   (pad "2" thru_hole circle (at 0 2.54) (size 1.7 1.7) (drill 1) (layers "*.Cu"))
                   (pad "3" thru_hole circle (at 0 5.08) (size 1.7 1.7) (drill 1) (layers "*.Cu"))"#
            )
        };
        let part = |first| {
            only(&board(
                "J1",
                "Connector:Header",
                "5 5",
                "F.Cu",
                &header(first),
            ))
        };
        assert_eq!(part("rect").orientation, Orientation::Marked);
        assert_eq!(part("circle").orientation, Orientation::Unmarked);
    }

    /// A part with no numbered pad, such as a standoff, is still on the
    /// board: a placement row for it is no finding.
    #[test]
    fn a_part_without_numbered_pads_is_on_the_board() {
        let standoff = board(
            "H1",
            "MountingHole:MountingHole_3.2mm_M3",
            "5 5",
            "F.Cu",
            r#"(pad "" np_thru_hole circle (at 0 0) (size 3.2 3.2) (drill 3.2) (layers "*.Cu" "*.Mask"))"#,
        );
        let rows =
            read_placement("Designator,Mid X,Mid Y,Rotation,Layer\nH1,5,5,0,Top\n").expect("reads");
        let report = check(&standoff, Some(&rows), &BTreeMap::new());
        assert!(report.findings.is_empty(), "{:?}", report.findings);
        assert_eq!(report.parts[0].orientation, Orientation::Any);
        assert_eq!(report.parts[0].size, [0.0, 0.0]);
    }

    #[test]
    fn pads_that_fit_one_way_need_no_mark() {
        let sot23 = r#"(pad "1" smd rect (at -0.95 1.1) (size 0.6 0.7) (layers "F.Cu"))
            (pad "2" smd rect (at 0.95 1.1) (size 0.6 0.7) (layers "F.Cu"))
            (pad "3" smd rect (at 0 -1.1) (size 0.6 0.7) (layers "F.Cu"))"#;
        let part = only(&board(
            "Q1",
            "Package_TO_SOT_SMD:SOT-23",
            "5 5",
            "F.Cu",
            sot23,
        ));
        assert_eq!(part.orientation, Orientation::Fixed);
    }

    #[test]
    fn a_placement_file_is_read_by_its_header() {
        let rows = read_placement(
            "Designator,Val,Package,Mid X,Mid Y,Rotation,Layer\n\"U1\",\"x, y\",\"SOIC\",20.000mm,-20.000mm,90,\"Bottom\"\n",
        )
        .expect("reads");
        assert_eq!(
            rows,
            vec![Row {
                designator: "U1".into(),
                x_mm: 20.0,
                y_mm: -20.0,
                rotation: 90.0,
                bottom: true,
            }]
        );
        assert!(
            read_placement("Ref,X,Y\n")
                .unwrap_err()
                .contains("rotation")
        );
    }

    fn two_parts() -> PcbBoard {
        PcbBoard::parse(&format!(
            r#"(kicad_pcb (version 20240108) (generator "test")
              (footprint "Package_SO:SOIC-8" (layer "F.Cu") (at 20 20 90)
                (property "Reference" "U1" (at 0 0) (layer "F.SilkS"))
                {})
              (footprint "Resistor_SMD:R_0603_1608Metric" (layer "F.Cu") (at 30 25)
                (property "Reference" "R1" (at 0 0) (layer "F.SilkS"))
                {})
              (footprint "LED_SMD:LED_0603_1608Metric" (layer "F.Cu") (at 40 25)
                (property "Reference" "D1" (at 0 0) (layer "F.SilkS"))
                (attr smd exclude_from_pos_files)
                {}))"#,
            soic8(BOX),
            pads_0603(""),
            pads_0603("") + CATHODE
        ))
        .expect("parses")
    }

    /// KiCad's own position file writes y up; the rows still land on the
    /// parts, and a resistor turned half way round is no finding.
    #[test]
    fn a_placement_file_that_agrees_with_the_board_has_no_findings() {
        let rows = read_placement(
            "Ref,Val,Package,PosX,PosY,Rot,Side\nU1,x,SOIC,20,-20,90,top\nR1,10k,R,30,-25,180,top\n",
        )
        .expect("reads");
        let report = check(&two_parts(), Some(&rows), &BTreeMap::new());
        let placement: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.code != "E-SYNTH-ASSY-001")
            .collect();
        assert!(placement.is_empty(), "{placement:?}");
        assert_eq!(report.frame.as_ref().map(|frame| frame.y), Some(-1));
        // D1 is kept out of the position file by its own footprint.
        assert!(report.unplaced.is_empty(), "{:?}", report.unplaced);
        let u1 = &report.parts[0];
        assert_eq!(u1.placed.as_ref().map(|placed| placed.pin1), Some(u1.pin1));
    }

    #[test]
    fn a_placement_file_that_turns_flips_or_moves_a_part_is_wrong() {
        let rows = read_placement(
            "Designator,Mid X,Mid Y,Rotation,Layer\nU1,20,20,270,Top\nR1,30,25,0,Bottom\nR2,1,1,0,Top\n",
        )
        .expect("reads");
        let report = check(&two_parts(), Some(&rows), &BTreeMap::new());
        let messages: Vec<_> = report
            .findings
            .iter()
            .filter(|finding| finding.code != "E-SYNTH-ASSY-001")
            .map(|finding| (finding.code, finding.message.as_str()))
            .collect();
        assert!(
            messages
                .iter()
                .any(|(code, message)| *code == "E-SYNTH-ASSY-002"
                    && message.starts_with("The placement file turns U1 180°")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|(_, message)| message.contains("puts R1 on the bottom")),
            "{messages:?}"
        );
        assert!(
            messages
                .iter()
                .any(|(code, message)| *code == "E-SYNTH-ASSY-003" && message.contains("R2")),
            "{messages:?}"
        );
        // A reviewed correction explains the turn.
        let corrections = BTreeMap::from([("U1".to_string(), 180.0)]);
        let report = check(&two_parts(), Some(&rows), &corrections);
        assert!(
            !report
                .findings
                .iter()
                .any(|finding| finding.message.contains("turns U1")),
            "{:?}",
            report.findings
        );
        // Moving one part away from the rest is seen, however the file's
        // origin lies.
        let shifted = read_placement(
            "Designator,Mid X,Mid Y,Rotation,Layer\nU1,120,120,90,Top\nR1,131,125,0,Top\n",
        )
        .expect("reads");
        let report = check(&two_parts(), Some(&shifted), &BTreeMap::new());
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.message.contains("mm from its pads")),
            "{:?}",
            report.findings
        );
    }
}
