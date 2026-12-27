// SPDX-License-Identifier: Apache-2.0
//! Whether each footprint on a board is still the footprint the baseline gave
//! it, only moved, turned or flipped to the other side.
//!
//! The topology comparison keys pads by `REF.PAD` and checks their nets, so it
//! cannot see a footprint whose pads were redrawn: a pad moved inside the
//! part, a pad resized, a part swapped for another library footprint, or a
//! footprint mirrored without going to the other side. Each of those is
//! legal copper to KiCad and a part that cannot be soldered on, or one whose
//! pins land on the wrong pads. A router never does this; a model writing the
//! board file can.
//!
//! The comparison does not assume any KiCad flip or rotation convention. It
//! fits the rigid motion that carries the baseline's pads onto the
//! candidate's, by the pad numbers, and then requires every pad to land, with
//! the same shape, size, drill and orientation. A mirror is part of that
//! motion exactly when the part changed sides: mirrored on the same side, or
//! not mirrored on the other, is a part whose pins do not meet its pads.

// Pad coordinates are i64 nanometres. A board spans at most ~1e9 nm, six
// orders of magnitude inside f64's 52-bit mantissa, so the conversions to
// f64 for the fit are exact.
#![allow(clippy::cast_precision_loss)]

use std::collections::BTreeMap;

use crate::pcb_read::{Footprint, Pad, PcbBoard};

/// How far a pad may land from where the fitted motion puts it, in nm. KiCad
/// writes millimetres to six places and a turn by an arbitrary angle rounds,
/// so this absorbs that and nothing a real edit could hide in.
const POSITION_TOLERANCE_NM: f64 = 10_000.0;

/// How far a pad or drill dimension may differ, in nm.
const SIZE_TOLERANCE_NM: i64 = 10_000;

/// Smallest spread of pad groups, in nm, that fixes the fitted turn. Below
/// it (one pad, or pads stacked on one point) any turn fits the positions.
const MIN_SPREAD_NM: f64 = 50_000.0;

/// Every footprint present on both boards whose geometry changed, as a
/// human-readable reason naming the reference.
#[must_use]
pub fn changed_footprints(baseline: &PcbBoard, candidate: &PcbBoard) -> Vec<String> {
    let mut reasons = Vec::new();
    for original in &baseline.footprints {
        let Some(placed) = candidate
            .footprints
            .iter()
            .find(|f| f.reference == original.reference)
        else {
            continue;
        };
        if let Some(reason) = compare(original, placed) {
            reasons.push(format!("footprint {}: {reason}", original.reference));
        }
    }
    reasons
}

pub(crate) fn is_bottom(footprint: &Footprint) -> bool {
    footprint.layer.starts_with("B.")
}

/// Why `placed` is not `original` moved, turned or flipped; `None` when it is.
fn compare(original: &Footprint, placed: &Footprint) -> Option<String> {
    if original.lib_id != placed.lib_id {
        return Some(format!(
            "it was swapped from {} to {}",
            original.lib_id, placed.lib_id
        ));
    }
    let (before, after) = (census(original), census(placed));
    if before != after {
        return Some(format!(
            "its pads differ from its library footprint: {}",
            census_difference(&before, &after)
        ));
    }
    if original.pads.is_empty() {
        return None;
    }
    let flipped = is_bottom(original) != is_bottom(placed);
    let pairs = group_centroids(original, placed);
    let Some(motion) = Motion::fit(&pairs, flipped) else {
        // One pad, or every pad on one point: only shape and size are
        // comparable, and the turn is unknown, so orientation is not judged.
        return compare_pads(original, placed, None, flipped);
    };
    if motion.residual_nm > POSITION_TOLERANCE_NM {
        let other =
            Motion::fit(&pairs, !flipped).is_some_and(|m| m.residual_nm <= POSITION_TOLERANCE_NM);
        return Some(if other && flipped {
            format!(
                "it is on the {} side but its pads are not mirrored, so the part's pins cannot land on them",
                side_name(placed)
            )
        } else if other {
            "its pads are mirrored while it stays on the same side, so the part's pins cannot land on them".to_string()
        } else {
            format!(
                "its pads were moved within the footprint, by up to {:.3} mm",
                motion.residual_nm / 1e6
            )
        });
    }
    compare_pads(original, placed, Some(&motion), flipped)
}

/// How many pads each pad number has.
fn census(footprint: &Footprint) -> BTreeMap<&str, usize> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for pad in &footprint.pads {
        *counts.entry(pad.number.as_str()).or_default() += 1;
    }
    counts
}

/// The centroid of each pad number's pads.
fn centroids(footprint: &Footprint) -> BTreeMap<&str, (f64, f64)> {
    let mut sums: BTreeMap<&str, (f64, f64, f64)> = BTreeMap::new();
    for pad in &footprint.pads {
        let entry = sums.entry(pad.number.as_str()).or_default();
        entry.0 += pad.at.x_nm as f64;
        entry.1 += pad.at.y_nm as f64;
        entry.2 += 1.0;
    }
    sums.into_iter()
        .map(|(k, (x, y, n))| (k, (x / n, y / n)))
        .collect()
}

fn side_name(footprint: &Footprint) -> &'static str {
    if is_bottom(footprint) {
        "bottom"
    } else {
        "top"
    }
}

/// What the pad census lost and gained, e.g. `pad 3 missing; pad 9 added`.
fn census_difference(before: &BTreeMap<&str, usize>, after: &BTreeMap<&str, usize>) -> String {
    let mut parts = Vec::new();
    let label = |n: &str| {
        if n.is_empty() {
            "unnumbered pad".to_string()
        } else {
            format!("pad {n}")
        }
    };
    for (number, count) in before {
        let now = after.get(number).copied().unwrap_or(0);
        if now < *count {
            parts.push(format!("{} missing", label(number)));
        }
    }
    for (number, count) in after {
        let was = before.get(number).copied().unwrap_or(0);
        if was < *count {
            parts.push(format!("{} added", label(number)));
        }
    }
    parts.join("; ")
}

/// A point on the baseline paired with its counterpart on the candidate, in nm.
pub(crate) type PointPair = ((f64, f64), (f64, f64));

/// The centroid of each pad number's pads on both boards, paired by number.
pub(crate) fn group_centroids(original: &Footprint, placed: &Footprint) -> Vec<PointPair> {
    let (a, b) = (centroids(original), centroids(placed));
    a.iter()
        .filter_map(|(k, p)| b.get(k).map(|q| (*p, *q)))
        .collect()
}

/// A rigid motion of the board plane, with an optional mirror applied first:
/// `q = R(theta) * M(p) + t`, where `M` negates y when `mirror` is set.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Motion {
    pub(crate) mirror: bool,
    pub(crate) cos: f64,
    pub(crate) sin: f64,
    tx: f64,
    ty: f64,
    /// Largest distance between a moved group centroid and its counterpart.
    pub(crate) residual_nm: f64,
}

impl Motion {
    /// The least-squares motion carrying `pairs.0` onto `pairs.1`, or `None`
    /// when the points are too close together to fix a turn.
    pub(crate) fn fit(pairs: &[PointPair], mirror: bool) -> Option<Self> {
        let n = pairs.len() as f64;
        if pairs.is_empty() {
            return None;
        }
        let m = |(x, y): (f64, f64)| if mirror { (x, -y) } else { (x, y) };
        let (mut ax, mut ay, mut bx, mut by) = (0.0, 0.0, 0.0, 0.0);
        for (p, q) in pairs {
            let p = m(*p);
            ax += p.0;
            ay += p.1;
            bx += q.0;
            by += q.1;
        }
        let (ax, ay, bx, by) = (ax / n, ay / n, bx / n, by / n);
        let spread = pairs
            .iter()
            .map(|(p, _)| {
                let p = m(*p);
                ((p.0 - ax).powi(2) + (p.1 - ay).powi(2)).sqrt()
            })
            .fold(0.0_f64, f64::max);
        if spread < MIN_SPREAD_NM {
            return None;
        }
        let (mut dot, mut cross) = (0.0, 0.0);
        for (p, q) in pairs {
            let p = m(*p);
            let (px, py) = (p.0 - ax, p.1 - ay);
            let (qx, qy) = (q.0 - bx, q.1 - by);
            dot += px * qx + py * qy;
            cross += px * qy - py * qx;
        }
        let theta = cross.atan2(dot);
        let (sin, cos) = theta.sin_cos();
        let mut motion = Self {
            mirror,
            cos,
            sin,
            tx: bx - (cos * ax - sin * ay),
            ty: by - (sin * ax + cos * ay),
            residual_nm: 0.0,
        };
        motion.residual_nm = pairs
            .iter()
            .map(|(p, q)| {
                let moved = motion.apply(*p);
                ((moved.0 - q.0).powi(2) + (moved.1 - q.1).powi(2)).sqrt()
            })
            .fold(0.0_f64, f64::max);
        Some(motion)
    }

    pub(crate) fn linear(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let (x, y) = if self.mirror { (x, -y) } else { (x, y) };
        (self.cos * x - self.sin * y, self.sin * x + self.cos * y)
    }

    pub(crate) fn apply(&self, p: (f64, f64)) -> (f64, f64) {
        let (x, y) = self.linear(p);
        (x + self.tx, y + self.ty)
    }
}

/// Every pad of `original` matched to a pad of the same number on `placed`
/// where the motion puts it, with the same kind, shape, size, drill, layers
/// and orientation.
fn compare_pads(
    original: &Footprint,
    placed: &Footprint,
    motion: Option<&Motion>,
    flipped: bool,
) -> Option<String> {
    let mut used = vec![false; placed.pads.len()];
    for pad in &original.pads {
        let target = motion.map(|m| m.apply((pad.at.x_nm as f64, pad.at.y_nm as f64)));
        let best = placed
            .pads
            .iter()
            .enumerate()
            .filter(|(i, p)| !used[*i] && p.number == pad.number)
            .map(|(i, p)| {
                let distance = target.map_or(0.0, |(x, y)| {
                    ((p.at.x_nm as f64 - x).powi(2) + (p.at.y_nm as f64 - y).powi(2)).sqrt()
                });
                (i, p, distance)
            })
            .min_by(|a, b| a.2.total_cmp(&b.2));
        let Some((index, other, distance)) = best else {
            return Some(format!("pad {} has no counterpart", pad.number));
        };
        if distance > POSITION_TOLERANCE_NM {
            return Some(format!(
                "pad {} was moved within the footprint by {:.3} mm",
                pad.number,
                distance / 1e6
            ));
        }
        used[index] = true;
        if let Some(reason) = pad_difference(pad, other, motion, flipped) {
            return Some(format!("pad {} {reason}", pad.number));
        }
    }
    None
}

/// How one pad differs from its counterpart, if it does.
fn pad_difference(a: &Pad, b: &Pad, motion: Option<&Motion>, flipped: bool) -> Option<String> {
    if a.kind != b.kind {
        return Some(format!("changed from {} to {}", a.kind, b.kind));
    }
    if a.shape != b.shape {
        return Some(format!("changed shape from {} to {}", a.shape, b.shape));
    }
    let sorted = |(w, h): (i64, i64)| if w <= h { (w, h) } else { (h, w) };
    let close = |x: (i64, i64), y: (i64, i64)| {
        (x.0 - y.0).abs() <= SIZE_TOLERANCE_NM && (x.1 - y.1).abs() <= SIZE_TOLERANCE_NM
    };
    if !close(sorted(a.size_nm), sorted(b.size_nm)) {
        return Some(format!(
            "changed size from {:.3} x {:.3} mm to {:.3} x {:.3} mm",
            a.size_nm.0 as f64 / 1e6,
            a.size_nm.1 as f64 / 1e6,
            b.size_nm.0 as f64 / 1e6,
            b.size_nm.1 as f64 / 1e6
        ));
    }
    if !close(sorted(a.drill_nm), sorted(b.drill_nm)) {
        return Some("changed its drill".to_string());
    }
    // A hole that is not plated has no copper, and goes through the whole
    // board whatever copper layers its pad names. KiCad writes one drawn on
    // "F&B.Cu" back on "*.Cu" when it saves the board, so the copper layers
    // of such a pad say nothing about the footprint.
    let bare_hole = a.kind == "np_thru_hole";
    let layers = |p: &Pad, swap: bool| {
        let mut names: Vec<String> = p
            .layers
            .iter()
            .filter(|l| !(bare_hole && l.ends_with(".Cu")))
            .map(|l| {
                if !swap {
                    l.clone()
                } else if let Some(rest) = l.strip_prefix("F.") {
                    format!("B.{rest}")
                } else if let Some(rest) = l.strip_prefix("B.") {
                    format!("F.{rest}")
                } else {
                    l.clone()
                }
            })
            .collect();
        names.sort();
        names
    };
    if layers(a, flipped) != layers(b, false) {
        return Some(format!(
            "is on layers {:?}, where its footprint puts it on {:?}",
            b.layers,
            layers(a, flipped)
        ));
    }
    if let (Some(motion), Some(axis_a), Some(axis_b)) = (motion, long_axis(a), long_axis(b)) {
        let moved = motion.linear(axis_a);
        let alignment = (moved.0 * axis_b.0 + moved.1 * axis_b.1).abs();
        // cos 2 degrees: a pad turned against its footprint by any real
        // amount, not rounding.
        if alignment < 0.999_4 {
            return Some("was turned within the footprint".to_string());
        }
    }
    None
}

/// The direction of a pad's longer side on the board, as a unit vector, or
/// `None` for a pad that is as wide as it is long.
///
/// A pad's written angle is its orientation on the board, counter-clockwise
/// on screen with y pointing down, so its local x axis runs along
/// `(cos a, -sin a)` and its local y axis along `(sin a, cos a)`.
fn long_axis(pad: &Pad) -> Option<(f64, f64)> {
    let (w, h) = pad.size_nm;
    if (w - h).abs() <= SIZE_TOLERANCE_NM {
        return None;
    }
    let (sin, cos) = pad.angle_deg.to_radians().sin_cos();
    Some(if w > h { (cos, -sin) } else { (sin, cos) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A board holding one footprint, `U1`, at `at` turned `rot` degrees on
    /// `layer`, with pads given in footprint-local millimetres as
    /// `(number, x, y, w, h)`. The pads are written in KiCad's form, local
    /// offsets with the absolute angle, and read back through the real
    /// reader, so the test exercises the same positions a board file gives.
    fn board(
        at: (f64, f64),
        rot: f64,
        layer: &str,
        lib: &str,
        pads: &[(&str, f64, f64, f64, f64)],
    ) -> PcbBoard {
        let copper = if layer.starts_with("B.") { "B" } else { "F" };
        let mut written = String::new();
        for (n, x, y, w, h) in pads {
            use std::fmt::Write as _;
            let _ = writeln!(
                written,
                "(pad \"{n}\" smd rect (at {x} {y} {rot}) (size {w} {h}) (layers \"{copper}.Cu\" \"{copper}.Paste\" \"{copper}.Mask\"))"
            );
        }
        let pads = written;
        let text = format!(
            "(kicad_pcb (version 20240108) (generator \"test\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (footprint \"{lib}\" (layer \"{layer}\") (at {} {} {rot})\n\
             (property \"Reference\" \"U1\")\n{pads})\n\
             (gr_line (start 0 0) (end 50 0) (layer \"Edge.Cuts\"))\n)",
            at.0, at.1
        );
        PcbBoard::parse(&text).expect("test board parses")
    }

    /// An asymmetric three-pad part: its mirror image is a different part.
    const SOT: [(&str, f64, f64, f64, f64); 3] = [
        ("1", -0.95, 1.1, 0.6, 1.0),
        ("2", 0.95, 1.1, 0.6, 1.0),
        ("3", 0.0, -1.1, 0.6, 1.0),
    ];

    fn mirror_y(
        pads: &[(&'static str, f64, f64, f64, f64)],
    ) -> Vec<(&'static str, f64, f64, f64, f64)> {
        pads.iter()
            .map(|&(n, x, y, w, h)| (n, x, -y, w, h))
            .collect()
    }

    #[test]
    fn a_footprint_moved_and_turned_is_the_same_footprint() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        for rot in [90.0, 180.0, 270.0, 33.0] {
            let placed = board(
                (31.5, 22.25),
                rot,
                "F.Cu",
                "Package_TO_SOT_SMD:SOT-23",
                &SOT,
            );
            assert_eq!(
                changed_footprints(&original, &placed),
                Vec::<String>::new(),
                "turned {rot}"
            );
        }
    }

    #[test]
    fn a_footprint_flipped_to_the_bottom_with_mirrored_pads_is_the_same_footprint() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let placed = board(
            (20.0, 15.0),
            0.0,
            "B.Cu",
            "Package_TO_SOT_SMD:SOT-23",
            &mirror_y(&SOT),
        );
        assert_eq!(changed_footprints(&original, &placed), Vec::<String>::new());
    }

    /// A board with one footprint: an unplated hole and a plated one, each
    /// on the copper layers given.
    fn holes(bare: &str, plated: &str) -> PcbBoard {
        PcbBoard::parse(&format!(
            r#"(kicad_pcb (version 20260206)
  (footprint "lib:switch" (layer "F.Cu") (at 10 10)
    (property "Reference" "SW1" (at 0 0) (layer "F.SilkS"))
    (pad "" np_thru_hole circle (at -3.58 0) (size 0.8 0.8) (drill 0.8) (layers "{bare}" "*.Mask"))
    (pad "1" thru_hole circle (at 0 0) (size 1.6 1.6) (drill 0.8) (layers "{plated}" "*.Mask"))
    (pad "2" thru_hole circle (at 2.54 1) (size 1.6 1.6) (drill 0.8) (layers "*.Cu" "*.Mask"))))"#
        ))
        .expect("board")
    }

    #[test]
    fn an_unplated_hole_kicad_saved_on_every_copper_layer_is_the_same_hole() {
        let reasons = changed_footprints(&holes("F&B.Cu", "*.Cu"), &holes("*.Cu", "*.Cu"));
        assert_eq!(reasons, Vec::<String>::new());
        // A plated pad taken off the inner layers is another pad.
        let reasons = changed_footprints(&holes("*.Cu", "*.Cu"), &holes("*.Cu", "F&B.Cu"));
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("is on layers"), "{reasons:?}");
    }

    #[test]
    fn a_footprint_on_the_bottom_with_pads_not_mirrored_is_reported() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let placed = board((20.0, 15.0), 0.0, "B.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let reasons = changed_footprints(&original, &placed);
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("not mirrored"), "{reasons:?}");
    }

    #[test]
    fn a_footprint_mirrored_on_the_same_side_is_reported() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let placed = board(
            (20.0, 15.0),
            90.0,
            "F.Cu",
            "Package_TO_SOT_SMD:SOT-23",
            &mirror_y(&SOT),
        );
        let reasons = changed_footprints(&original, &placed);
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(
            reasons[0].contains("mirrored while it stays"),
            "{reasons:?}"
        );
    }

    #[test]
    fn a_swapped_library_footprint_is_reported() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let placed = board(
            (10.0, 10.0),
            0.0,
            "F.Cu",
            "Package_TO_SOT_SMD:SOT-323",
            &SOT,
        );
        assert!(changed_footprints(&original, &placed)[0].contains("swapped"));
    }

    #[test]
    fn a_moved_resized_or_extra_pad_is_reported() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let mut moved = SOT.to_vec();
        moved[2].1 = 0.4;
        let mut resized = SOT.to_vec();
        resized[0].3 = 0.9;
        let mut extra = SOT.to_vec();
        extra.push(("4", 0.0, 0.0, 0.5, 0.5));
        for (pads, expected) in [(moved, "moved"), (resized, "size"), (extra, "pad 4 added")] {
            let placed = board(
                (10.0, 10.0),
                0.0,
                "F.Cu",
                "Package_TO_SOT_SMD:SOT-23",
                &pads,
            );
            let reasons = changed_footprints(&original, &placed);
            assert_eq!(reasons.len(), 1, "{reasons:?}");
            assert!(reasons[0].contains(expected), "{expected}: {reasons:?}");
        }
    }

    #[test]
    fn a_pad_turned_within_its_footprint_is_reported() {
        let original = board((10.0, 10.0), 0.0, "F.Cu", "Package_TO_SOT_SMD:SOT-23", &SOT);
        let mut turned = SOT.to_vec();
        turned[2].3 = 1.0;
        turned[2].4 = 0.6;
        let placed = board(
            (10.0, 10.0),
            0.0,
            "F.Cu",
            "Package_TO_SOT_SMD:SOT-23",
            &turned,
        );
        let reasons = changed_footprints(&original, &placed);
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("turned"), "{reasons:?}");
    }
}
