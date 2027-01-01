// SPDX-License-Identifier: Apache-2.0
//! Read a finished board's placement back into Synth's [`Placement`].
//!
//! A part's side and turn are not taken from the angle its footprint stores:
//! KiCad flips a footprint left-right or top-bottom depending on a setting,
//! and a model writing the file may do either, so the stored angle of a
//! bottom-side part means different things in different files. Instead, the
//! motion that carries Synth's own footprint (the baseline export, whose
//! convention Synth defines) onto the finished one is fitted from the pads,
//! as the footprint-identity check does, and the side and turn are read from
//! that motion. Whatever wrote the file, a part is where its pads are.

// Coordinates are i64 nanometres, exact in f64 at board scale (see
// `footprint_identity`).
#![allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]

use synth_drc::finished::{FinishedPlacement, quarter_turn};
use synth_geometry::{Layer, Point, Rect};
use synth_ir::Board;
use synth_place::{ComponentPlacement, Placement};

use crate::footprint_identity::{Motion, group_centroids, is_bottom};
use crate::pcb_read::{Footprint, PcbBoard};

/// The placement of `candidate`, a finished board of the design `board`,
/// using `baseline` (Synth's un-routed export of the same design) as the
/// reference for each footprint's frame.
///
/// A part missing from either board is left out: the topology comparison
/// already reports it.
#[must_use]
pub fn finished_placement(
    board: &Board,
    baseline: &PcbBoard,
    candidate: &PcbBoard,
) -> FinishedPlacement {
    let mut components = Vec::new();
    let mut off_quarter = Vec::new();
    let drawn_courtyards = candidate
        .footprints
        .iter()
        .filter(|f| f.source.contains(".CrtYd\""))
        .map(|f| f.reference.clone())
        .collect();
    for component in &board.components {
        let (Some(original), Some(placed)) = (
            footprint(baseline, &component.refdes),
            footprint(candidate, &component.refdes),
        ) else {
            continue;
        };
        let frame = placed_frame(original, placed);
        let Some(rotation) = quarter_turn(frame.degrees) else {
            off_quarter.push((component.refdes.clone(), frame.degrees.rem_euclid(360.0)));
            continue;
        };
        let layer = if frame.bottom {
            Layer::Bottom
        } else {
            Layer::Top
        };
        let center = synth_place::courtyard_center_from_origin_on_layer(
            component.part.as_ref(),
            frame.origin,
            rotation,
            layer,
        );
        components.push(ComponentPlacement {
            id: component.id,
            center,
            rotation,
            layer,
        });
    }
    FinishedPlacement {
        placement: Placement {
            board_outline: outline(candidate),
            components,
        },
        off_quarter,
        drawn_courtyards,
    }
}

fn footprint<'a>(board: &'a PcbBoard, refdes: &str) -> Option<&'a Footprint> {
    board.footprints.iter().find(|f| f.reference == refdes)
}

/// A placed footprint's origin, side and turn in Synth's convention.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub origin: Point,
    pub bottom: bool,
    /// Synth placement rotation, in degrees: counter-clockwise on screen.
    pub degrees: f64,
}

/// Synth's local-to-board matrix for a footprint stored at `stored` degrees.
///
/// Top: the quarter turn `(x, y) -> (y, -x)` is +90 degrees, so the matrix is
/// `[[cos, sin], [-sin, cos]]`. Bottom: the local y is negated first (see
/// `synth_place::footprint_board_offset`).
fn synth_matrix(stored: f64, bottom: bool) -> [[f64; 2]; 2] {
    let (s, c) = stored.to_radians().sin_cos();
    if bottom {
        [[c, -s], [-s, -c]]
    } else {
        [[c, s], [-s, c]]
    }
}

/// Where `placed` sits, as Synth would have placed it, read from how its
/// pads moved relative to `original`.
#[must_use]
pub fn placed_frame(original: &Footprint, placed: &Footprint) -> Frame {
    let flipped = is_bottom(original) != is_bottom(placed);
    let pairs = group_centroids(original, placed);
    let Some(motion) = Motion::fit(&pairs, flipped) else {
        // One pad, or every pad on one point: the turn is not in the pads,
        // so the file's own angle is used, read the way Synth writes it.
        let bottom = is_bottom(placed);
        return Frame {
            origin: Point::new(placed.at.x_nm, placed.at.y_nm),
            bottom,
            degrees: if bottom {
                -placed.rotation_deg
            } else {
                placed.rotation_deg
            },
        };
    };
    let base = synth_matrix(original.rotation_deg, is_bottom(original));
    // Columns of the baseline frame, carried by the fitted motion.
    let col = |j: usize| motion.linear((base[0][j], base[1][j]));
    let (c0, c1) = (col(0), col(1));
    let m = [[c0.0, c1.0], [c0.1, c1.1]];
    let bottom = m[0][0] * m[1][1] - m[0][1] * m[1][0] < 0.0;
    // Top: m = [[cos r, sin r], [-sin r, cos r]].
    // Bottom: m = [[cos s, -sin s], [-sin s, -cos s]] with s the stored
    // angle, and the placement rotation is -s.
    let degrees = if bottom {
        -(-m[1][0]).atan2(m[0][0]).to_degrees()
    } else {
        m[0][1].atan2(m[0][0]).to_degrees()
    };
    let (x, y) = motion.apply((original.at.x_nm as f64, original.at.y_nm as f64));
    Frame {
        origin: Point::new(x.round() as i64, y.round() as i64),
        bottom,
        degrees,
    }
}

/// The bounding box of the board's `Edge.Cuts`.
fn outline(board: &PcbBoard) -> Rect {
    let mut points = board.edge_cuts.iter().flat_map(|(a, b)| [*a, *b]);
    let Some(first) = points.next() else {
        return Rect::new(Point::new(0, 0), Point::new(0, 0));
    };
    let (mut min_x, mut min_y, mut max_x, mut max_y) =
        (first.x_nm, first.y_nm, first.x_nm, first.y_nm);
    for p in points {
        min_x = min_x.min(p.x_nm);
        min_y = min_y.min(p.y_nm);
        max_x = max_x.max(p.x_nm);
        max_y = max_y.max(p.y_nm);
    }
    Rect::new(Point::new(min_x, min_y), Point::new(max_x, max_y))
}
