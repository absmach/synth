// SPDX-License-Identifier: Apache-2.0

//! Starting a route from the board an earlier route left.
//!
//! A large board takes Tau the better part of an hour. A repair then moves
//! two parts a fraction of a millimetre, and routing the board again from
//! nothing spends that hour once more on copper that had nothing to do with
//! the move. So the copper of the earlier board is put back for every net
//! the change did not touch, and Tau, which keeps copper it is given where
//! it is, routes only the rest.
//!
//! What comes back is copper a router laid on this design, for nets whose
//! pads stand exactly where they stood. Nothing is drawn here.

use std::collections::{BTreeMap, BTreeSet};

use crate::pcb_read::{Pad, PcbBoard, Point};

/// How far from a pad that moved or appeared the copper of another net is
/// not trusted to still be clear of it, beyond the pad's own reach.
const NEAR_MOVED_PAD_NM: i64 = 1_000_000;

/// What was carried over from the earlier board.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Carried {
    /// Nets whose copper was put back.
    pub nets: usize,
    /// Tracks, arcs and vias put back.
    pub items: usize,
    /// Nets of the earlier board left to be routed again: a pad of theirs
    /// moved, or their copper ran close to a pad that did.
    pub reopened: usize,
}

impl std::fmt::Display for Carried {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} nets ({} tracks and vias) kept, {} nets reopened",
            self.nets, self.items, self.reopened
        )
    }
}

type PadKey = (String, String, i64, i64, String);

/// The name of the net an item is on. A file that numbers its nets gives the
/// number, which the board's table turns into the name; one that does not
/// gives the name itself.
fn net_name(board: &PcbBoard, code: Option<u32>, written: Option<&String>) -> String {
    code.and_then(|code| board.nets.get(&code).cloned())
        .or_else(|| written.cloned())
        .unwrap_or_default()
}

/// Every pad that carries a net, by the name of the net.
fn pads_by_net(board: &PcbBoard) -> BTreeMap<String, BTreeSet<PadKey>> {
    let mut nets: BTreeMap<String, BTreeSet<PadKey>> = BTreeMap::new();
    for footprint in &board.footprints {
        for pad in &footprint.pads {
            let name = net_name(board, pad.net, pad.net_name.as_ref());
            if name.is_empty() {
                continue;
            }
            // KiCad writes a pad's layers in its own order when it saves a
            // board: the same layers in another order are the same pad.
            let mut layers = pad.layers.clone();
            layers.sort();
            nets.entry(name).or_default().insert((
                pad.footprint.clone(),
                pad.number.clone(),
                pad.at.x_nm,
                pad.at.y_nm,
                layers.join(","),
            ));
        }
    }
    nets
}

/// Where each pad of the board stands, with its copper geometry and net.
/// Net codes are omitted from the geometry: KiCad may renumber them on save.
fn pad_sites(board: &PcbBoard) -> BTreeMap<(String, String, i64, i64), (Pad, String)> {
    let mut sites = BTreeMap::new();
    for footprint in &board.footprints {
        for pad in &footprint.pads {
            let name = net_name(board, pad.net, pad.net_name.as_ref());
            let mut geometry = pad.clone();
            geometry.net = None;
            geometry.net_name = None;
            // KiCad may reorder equivalent layer lists when it saves a board.
            geometry.layers.sort();
            sites.insert(
                (
                    pad.footprint.clone(),
                    pad.number.clone(),
                    pad.at.x_nm,
                    pad.at.y_nm,
                ),
                (geometry, name),
            );
        }
    }
    sites
}

/// One piece of the earlier board's copper: its net, the points it runs
/// through, and its text.
struct Piece<'a> {
    net: String,
    points: Vec<Point>,
    source: &'a str,
}

fn pieces(board: &PcbBoard) -> Vec<Piece<'_>> {
    let name =
        |code: Option<u32>, written: &Option<String>| net_name(board, code, written.as_ref());
    let mut all = Vec::new();
    for segment in &board.segments {
        all.push(Piece {
            net: name(segment.net, &segment.net_name),
            points: vec![segment.start, segment.end],
            source: &segment.source,
        });
    }
    for arc in &board.arcs {
        all.push(Piece {
            net: name(arc.net, &arc.net_name),
            points: vec![arc.start, arc.mid, arc.end],
            source: &arc.source,
        });
    }
    for via in &board.vias {
        all.push(Piece {
            net: name(via.net, &via.net_name),
            points: vec![via.at],
            source: &via.source,
        });
    }
    all
}

/// The block with its net written as the new board numbers it. A block that
/// names its net is right already; one that gives only a number is renumbered
/// when the two boards number the net differently.
fn renumbered(block: &str, from: Option<u32>, to: Option<u32>) -> String {
    let (Some(from), Some(to)) = (from, to) else {
        return block.to_string();
    };
    if from == to {
        return block.to_string();
    }
    for close in [")", " "] {
        let old = format!("(net {from}{close}");
        if block.contains(&old) {
            return block.replacen(&old, &format!("(net {to}{close}"), 1);
        }
    }
    block.to_string()
}

/// The unrouted board with the copper of `previous` put back for every net
/// the change between the two did not touch. `None` when either board cannot
/// be read, when they do not have the same copper layers, or when nothing can
/// be carried: the route then starts from the bare board as it always did.
pub(crate) fn with_previous_copper(bare: &str, previous: &str) -> Option<(String, Carried)> {
    let new = PcbBoard::parse(bare).ok()?;
    let old = PcbBoard::parse(previous).ok()?;
    if new.copper_layers() != old.copper_layers() {
        return None;
    }
    let (now, then) = (pads_by_net(&new), pads_by_net(&old));
    let mut kept: BTreeSet<&str> = now
        .iter()
        .filter(|(net, pads)| then.get(*net) == Some(*pads))
        .map(|(net, _)| net.as_str())
        .collect();
    // Pads that are new, moved, reassigned, or have different copper geometry:
    // the earlier copper was laid without this exact pad. Reopen their own
    // nets and nearby nets whose old copper may no longer clear them.
    let before = pad_sites(&old);
    let changed: Vec<(i64, i64, i64, String)> = pad_sites(&new)
        .into_iter()
        .filter(|(site, current)| before.get(site) != Some(current))
        .map(|((_, _, x, y), (pad, net))| {
            let reach = pad.size_nm.0.max(pad.size_nm.1) / 2;
            (x, y, reach + NEAR_MOVED_PAD_NM, net)
        })
        .collect();
    for (_, _, _, net) in &changed {
        kept.remove(net.as_str());
    }
    let all = pieces(&old);
    let had: BTreeSet<&str> = all
        .iter()
        .map(|piece| piece.net.as_str())
        .filter(|net| !net.is_empty())
        .collect();
    for piece in &all {
        if !kept.contains(piece.net.as_str()) {
            continue;
        }
        let near = changed.iter().any(|(x, y, reach, net)| {
            *net != piece.net
                && piece
                    .points
                    .windows(2)
                    .chain(std::iter::once(&piece.points[..1]))
                    .any(|run| {
                        let (a, b) = (run[0], run[run.len() - 1]);
                        within(*x, *y, a, b, *reach)
                    })
        });
        if near {
            kept.remove(piece.net.as_str());
        }
    }
    let codes: BTreeMap<&str, u32> = new
        .nets
        .iter()
        .map(|(code, name)| (name.as_str(), *code))
        .collect();
    let old_codes: BTreeMap<&str, u32> = old
        .nets
        .iter()
        .map(|(code, name)| (name.as_str(), *code))
        .collect();
    let mut blocks = String::new();
    let mut carried = Carried {
        nets: 0,
        items: 0,
        reopened: had.iter().filter(|net| !kept.contains(*net)).count(),
    };
    let mut carried_nets = BTreeSet::new();
    for piece in &all {
        if !kept.contains(piece.net.as_str()) {
            continue;
        }
        let net = piece.net.as_str();
        blocks.push('\t');
        blocks.push_str(&renumbered(
            piece.source.trim(),
            old_codes.get(net).copied(),
            codes.get(net).copied(),
        ));
        blocks.push('\n');
        carried.items += 1;
        carried_nets.insert(net);
    }
    carried.nets = carried_nets.len();
    if carried.items == 0 {
        return None;
    }
    let close = bare.trim_end().rfind(')')?;
    let mut out = bare[..close].trim_end().to_string();
    out.push('\n');
    out.push_str(&blocks);
    out.push_str(")\n");
    Some((out, carried))
}

/// Whether a point is within `reach` nanometres of the run from `a` to `b`.
#[allow(
    clippy::cast_precision_loss,
    reason = "board coordinates in nanometres fit an f64 exactly"
)]
fn within(x: i64, y: i64, a: Point, b: Point, reach: i64) -> bool {
    distance_to_run(x, y, a, b) <= reach as f64
}

/// The distance from a point to the run from `a` to `b`, in nanometres.
#[allow(
    clippy::cast_precision_loss,
    reason = "board coordinates in nanometres fit an f64 exactly"
)]
fn distance_to_run(x: i64, y: i64, a: Point, b: Point) -> f64 {
    let (px, py) = (x as f64, y as f64);
    let (ax, ay, bx, by) = (a.x_nm as f64, a.y_nm as f64, b.x_nm as f64, b.y_nm as f64);
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let along = if length == 0.0 {
        0.0
    } else {
        (((px - ax) * dx + (py - ay) * dy) / length).clamp(0.0, 1.0)
    };
    (px - (ax + along * dx)).hypot(py - (ay + along * dy))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A board of two resistors and a capacitor: net A joins R1.2 to R2.1,
    /// net B joins R2.2 to C1.1. `r2_x` is where R2 stands, and `copper`
    /// the routed tracks.
    fn board(r2_x: f64, copper: &str) -> String {
        format!(
            r#"(kicad_pcb (version 20240108) (generator "pcbnew")
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal))
  (net 0 "") (net 1 "A") (net 2 "B")
  (footprint "R" (layer "F.Cu") (at 10 10) (property "Reference" "R1")
    (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu") (net 1 "A")))
  (footprint "R" (layer "F.Cu") (at {r2_x} 10) (property "Reference" "R2")
    (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net 1 "A"))
    (pad "2" smd rect (at 1 0) (size 1 1) (layers "F.Cu") (net 2 "B")))
  (footprint "C" (layer "F.Cu") (at 40 10) (property "Reference" "C1")
    (pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net 2 "B")))
{copper})
"#
        )
    }

    const ROUTED: &str = r#"  (segment (start 11 10) (end 19 10) (width 0.2) (layer "F.Cu") (net 1) (uuid "a1"))
  (segment (start 21 10) (end 39 10) (width 0.2) (layer "F.Cu") (net 2) (uuid "b1"))
  (via (at 30 10) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 2) (uuid "b2"))
"#;

    /// Nothing moved: every net's copper comes back, and nothing else.
    #[test]
    fn a_board_that_did_not_change_gets_all_its_copper_back() {
        let (out, carried) =
            with_previous_copper(&board(20.0, ""), &board(20.0, ROUTED)).expect("carried");
        assert_eq!(
            carried,
            Carried {
                nets: 2,
                items: 3,
                reopened: 0
            }
        );
        let read = PcbBoard::parse(&out).expect("the board still reads");
        assert_eq!((read.segments.len(), read.vias.len()), (2, 1));
    }

    /// R2 moved: both nets end on it, so both are routed again.
    /// KiCad saves a pad's layers in its own order. A board it saved is
    /// still the same board, and all of its copper comes back.
    #[test]
    fn a_board_kicad_saved_with_pad_layers_in_another_order_is_the_same_board() {
        let ours = board(20.0, "").replace(
            r#"(layers "F.Cu")"#,
            r#"(layers "F.Cu" "F.Paste" "F.Mask")"#,
        );
        let saved = board(20.0, ROUTED).replace(
            r#"(layers "F.Cu")"#,
            r#"(layers "F.Cu" "F.Mask" "F.Paste")"#,
        );
        assert_ne!(ours, board(20.0, ""), "the fixture has pads to rewrite");
        let (_, carried) = with_previous_copper(&ours, &saved).expect("carried");
        assert_eq!((carried.nets, carried.items, carried.reopened), (2, 3, 0));
    }

    #[test]
    fn a_net_whose_pad_moved_is_routed_again() {
        assert_eq!(
            with_previous_copper(&board(20.5, ""), &board(20.0, ROUTED)),
            None,
            "nothing is left to carry"
        );
    }

    /// C1 moved a little: net B is routed again, net A's copper stands far
    /// from the move and comes back.
    #[test]
    fn copper_far_from_the_move_is_kept_and_the_moved_net_reopened() {
        let moved = board(20.0, "").replace("(at 40 10)", "(at 40.3 10)");
        let (out, carried) = with_previous_copper(&moved, &board(20.0, ROUTED)).expect("carried");
        assert_eq!(
            carried,
            Carried {
                nets: 1,
                items: 1,
                reopened: 1
            }
        );
        assert!(out.contains("(uuid \"a1\")") && !out.contains("(uuid \"b1\")"));
    }

    /// A pad of another net moved to stand on kept copper: that copper is no
    /// longer known to be clear of it, and its net is routed again too.
    #[test]
    fn copper_that_a_moved_pad_now_stands_by_is_not_kept() {
        // C1 moves onto the track of net A.
        let moved = board(20.0, "").replace("(at 40 10)", "(at 16 10)");
        assert_eq!(with_previous_copper(&moved, &board(20.0, ROUTED)), None);
    }

    #[test]
    fn a_pad_resized_at_the_same_site_reopens_nearby_old_copper() {
        let bare = board(20.0, "").replace(
            r#"(pad "1" smd rect (at -1 0) (size 1 1) (layers "F.Cu") (net 2 "B"))"#,
            r#"(pad "1" smd rect (at -1 0) (size 3 3) (layers "F.Cu") (net 2 "B"))"#,
        );
        let previous = board(20.0, ROUTED).replace(
            "\n)",
            "\n  (segment (start 38 11.2) (end 42 11.2) (width 0.2) (layer \"F.Cu\") (net 1) (uuid \"a2\"))\n)",
        );

        // The old A track cleared the small B pad, but the enlarged pad now
        // overlaps it. Neither net's old copper should be carried into Tau.
        assert_eq!(with_previous_copper(&bare, &previous), None);
    }

    /// The new board numbers its nets another way: the copper follows the
    /// name, not the number.
    #[test]
    fn copper_follows_the_name_of_its_net() {
        let renamed = board(20.0, "")
            .replace("(net 1 \"A\")", "(net 5 \"A\")")
            .replace("(net 2 \"B\")", "(net 1 \"B\")");
        let (out, _) = with_previous_copper(&renamed, &board(20.0, ROUTED)).expect("carried");
        let read = PcbBoard::parse(&out).expect("the board still reads");
        let by_net: Vec<Option<u32>> = read.segments.iter().map(|s| s.net).collect();
        assert_eq!(by_net, [Some(5), Some(1)]);
    }

    /// A board with other layers is another board: start from nothing.
    #[test]
    fn a_board_with_other_layers_starts_from_nothing() {
        let four = board(20.0, "").replace(
            "(31 \"B.Cu\" signal)",
            "(1 \"In1.Cu\" signal) (31 \"B.Cu\" signal)",
        );
        assert_eq!(with_previous_copper(&four, &board(20.0, ROUTED)), None);
    }
}
