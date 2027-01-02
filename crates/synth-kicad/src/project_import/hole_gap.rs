//! How close a board's own copper comes to its via holes.
//!
//! A project that states no hole clearance is held to the default
//! manufacturer's. The designer may have built the board closer than that, for
//! another fabricator, and nothing in the project says so.

use synth_drc::pcb_read::{PcbBoard, Point, Via};

/// Buckets of this size, in nanometres, hold the vias by where they lie.
const CELL_NM: i64 = 1_000_000;

/// The via holes that have copper of another net too close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct HoleGap {
    /// From the edge of the hole to the nearest copper, in nanometres.
    pub smallest_nm: i64,
    pub holes: usize,
}

/// The via holes of `board` with a track, a pad or another via of a different
/// net closer than `limit_nm`. Poured copper is not looked at: it is poured
/// again at whatever distance the limit asks for.
pub(super) fn below(board: &PcbBoard, limit_nm: i64) -> Option<HoleGap> {
    let vias = &board.vias;
    let widest = vias.iter().map(|via| via.drill_nm).max()? / 2 + limit_nm;
    let cell = |point: Point| {
        (
            point.x_nm.div_euclid(CELL_NM),
            point.y_nm.div_euclid(CELL_NM),
        )
    };
    let mut buckets = std::collections::HashMap::<(i64, i64), Vec<usize>>::new();
    for (index, via) in vias.iter().enumerate() {
        buckets.entry(cell(via.at)).or_default().push(index);
    }
    let mut nearest = vec![f64::INFINITY; vias.len()];
    // Every via of another net within `reach` of the box from `low` to `high`.
    let mut see = |low: Point, high: Point, net: Option<u32>, gap: &dyn Fn(&Via) -> Option<f64>| {
        let (first, last) = (
            cell(Point {
                x_nm: low.x_nm - widest,
                y_nm: low.y_nm - widest,
            }),
            cell(Point {
                x_nm: high.x_nm + widest,
                y_nm: high.y_nm + widest,
            }),
        );
        for x in first.0..=last.0 {
            for y in first.1..=last.1 {
                for &index in buckets.get(&(x, y)).into_iter().flatten() {
                    let via = &vias[index];
                    if via.net == net || via.drill_nm <= 0 {
                        continue;
                    }
                    if let Some(gap) = gap(via) {
                        nearest[index] = nearest[index].min(gap - half(via.drill_nm));
                    }
                }
            }
        }
    };
    for track in board.segments.iter().chain(&board.arc_chords) {
        let (a, b) = (track.start, track.end);
        let low = Point {
            x_nm: a.x_nm.min(b.x_nm) - track.width_nm / 2,
            y_nm: a.y_nm.min(b.y_nm) - track.width_nm / 2,
        };
        let high = Point {
            x_nm: a.x_nm.max(b.x_nm) + track.width_nm / 2,
            y_nm: a.y_nm.max(b.y_nm) + track.width_nm / 2,
        };
        see(low, high, track.net, &|via| {
            via.layers.contains(&track.layer).then(|| {
                synth_drc::dfm::segment_distance_nm((a, b), (via.at, via.at)) - half(track.width_nm)
            })
        });
    }
    for other in vias {
        let r = other.size_nm / 2;
        let low = Point {
            x_nm: other.at.x_nm - r,
            y_nm: other.at.y_nm - r,
        };
        let high = Point {
            x_nm: other.at.x_nm + r,
            y_nm: other.at.y_nm + r,
        };
        see(low, high, other.net, &|via| {
            via.layers
                .iter()
                .any(|layer| other.layers.contains(layer))
                .then(|| {
                    synth_drc::dfm::segment_distance_nm((other.at, other.at), (via.at, via.at))
                        - half(other.size_nm)
                })
        });
    }
    for pad in board.pads() {
        let (offset, size) = pad.frame();
        // The pad at any angle lies inside this square.
        #[allow(clippy::cast_possible_truncation)] // a pad's own size
        let r = (size.0.hypot(size.1) / 2.0 + offset.0.hypot(offset.1)).ceil() as i64;
        let low = Point {
            x_nm: pad.at.x_nm - r,
            y_nm: pad.at.y_nm - r,
        };
        let high = Point {
            x_nm: pad.at.x_nm + r,
            y_nm: pad.at.y_nm + r,
        };
        see(low, high, pad.net, &|via| {
            pad.layers
                .iter()
                .any(|layer| layer == "*.Cu" || via.layers.contains(layer))
                .then(|| pad.copper_distance_nm(via.at))
        });
    }
    #[allow(clippy::cast_possible_truncation)] // below the limit, which fits
    let near: Vec<i64> = nearest
        .into_iter()
        .filter(|gap| gap.is_finite())
        .map(|gap| gap.round() as i64)
        // Touching copper is a short or a custom pad's box, not a spacing.
        .filter(|gap| (1..limit_nm).contains(gap))
        .collect();
    near.iter().min().map(|smallest| HoleGap {
        smallest_nm: *smallest,
        holes: near.len(),
    })
}

#[allow(clippy::cast_precision_loss)] // board sizes are exact in f64
fn half(nm: i64) -> f64 {
    nm as f64 / 2.0
}

#[cfg(test)]
mod tests {
    use super::{HoleGap, below};
    use synth_drc::pcb_read::PcbBoard;

    /// A via of net A at the origin with a 0.2 mm hole, and `copper`.
    fn gap(copper: &str) -> Option<HoleGap> {
        let board = PcbBoard::parse(&format!(
            "(kicad_pcb (version 20240108) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n\
             (net 0 \"\") (net 1 \"A\") (net 2 \"B\")\n\
             (via (at 0 0) (size 0.4) (drill 0.2) (layers \"F.Cu\" \"B.Cu\") (net 1))\n{copper})"
        ))
        .expect("the board parses");
        below(&board, 200_000)
    }

    #[test]
    fn a_hole_is_measured_to_copper_of_another_net() {
        let found = |smallest_nm| {
            Some(HoleGap {
                smallest_nm,
                holes: 1,
            })
        };
        // The edge of a 0.1 mm track 0.3 mm away is 0.15 mm from the hole.
        let track = |y: f64, net: u32| {
            format!("(segment (start -5 {y}) (end 5 {y}) (width 0.1) (layer \"B.Cu\") (net {net}))")
        };
        assert_eq!(gap(&track(0.3, 2)), found(150_000));
        assert_eq!(gap(&track(0.35, 2)), None, "at the limit");
        assert_eq!(gap(&track(0.3, 1)), None, "its own net");
        let pad = |turn: u32| {
            format!(
                "(footprint \"Lib:Part\" (layer \"F.Cu\") (at 0 0 0)\n\
                 (pad \"1\" smd rect (at 0.76 0 {turn}) (size 1 0.5) (layers \"F.Cu\") (net 2 \"B\")))"
            )
        };
        assert_eq!(gap(&pad(0)), found(160_000));
        assert_eq!(gap(&pad(90)), None, "its short side is further away");
        let via = "(via (at 0.45 0) (size 0.4) (drill 0.2) (layers \"F.Cu\" \"B.Cu\") (net 2))";
        assert_eq!(
            gap(via).map(|g| (g.smallest_nm, g.holes)),
            Some((150_000, 2))
        );
    }
}
