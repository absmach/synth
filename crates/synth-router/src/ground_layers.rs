//! Signals routed on a ground plane.
//!
//! A track on a ground layer cuts a slot in the copper that carries the return
//! current of every signal above and below it. KiCad's check accepts it, since
//! the pour only gives way, and the plane-gap rules look at the tracks beside
//! a plane and not at those in it. So it is judged here, and it blocks.

use std::collections::BTreeMap;

use synth_drc::pcb_read::{PcbBoard, Point};

/// How much of the board ground must be poured over for a layer to be a ground
/// plane. The same share makes a zone a plane on import.
const PLANE_SHARE: f64 = 0.5;

/// Most nets named before the rest are counted.
const NAMED: usize = 8;

/// The inner layers that are ground planes: typed as planes by the design's own
/// export and covered by ground. A layer the design gives to signals
/// (`layers 6 signal "In3.Cu"`) is not typed as one.
#[allow(clippy::cast_precision_loss)] // board sizes are exact in f64
fn ground_planes<'a>(baseline: &'a PcbBoard, ground: &[String]) -> Vec<&'a str> {
    let (mut low, mut high) = ([i64::MAX; 2], [i64::MIN; 2]);
    for point in baseline.edge_cuts.iter().flat_map(|(a, b)| [a, b]) {
        low = [low[0].min(point.x_nm), low[1].min(point.y_nm)];
        high = [high[0].max(point.x_nm), high[1].max(point.y_nm)];
    }
    if low[0] >= high[0] || low[1] >= high[1] {
        return Vec::new();
    }
    let whole = (high[0] - low[0]) as f64 * (high[1] - low[1]) as f64;
    let is_ground = |net: &str| {
        if ground.is_empty() {
            synth_drc::is_ground_name(net)
        } else {
            ground.iter().any(|own| own == net)
        }
    };
    let copper = baseline.copper_layers();
    baseline
        .plane_layers
        .iter()
        .filter(|layer| copper.first() != Some(layer) && copper.last() != Some(layer))
        .filter(|layer| {
            let poured: f64 = baseline
                .zones
                .iter()
                .filter(|zone| !zone.rule_area)
                .filter(|zone| {
                    net_name(baseline, zone.net, zone.net_name.as_deref()).is_some_and(is_ground)
                })
                .flat_map(|zone| &zone.outlines)
                .filter(|(on, _)| on == *layer)
                .map(|(_, outline)| area(outline))
                .sum();
            poured >= PLANE_SHARE * whole
        })
        .map(String::as_str)
        .collect()
}

/// The one reason for every track of `routed` that runs on a ground plane and
/// is on a net that has no copper poured there.
pub(crate) fn blocking_reason(
    baseline: &PcbBoard,
    routed: &PcbBoard,
    ground: &[String],
) -> Option<String> {
    let planes = ground_planes(baseline, ground);
    if planes.is_empty() {
        return None;
    }
    let poured = |net: &str, layer: &str| {
        baseline
            .zones
            .iter()
            .filter(|zone| !zone.rule_area)
            .any(|zone| {
                net_name(baseline, zone.net, zone.net_name.as_deref()) == Some(net)
                    && zone.layers.iter().any(|on| on == layer)
            })
    };
    let mut runs: BTreeMap<(&str, &str), f64> = BTreeMap::new();
    for track in routed.segments.iter().chain(&routed.arc_chords) {
        let Some(layer) = planes.iter().find(|plane| **plane == track.layer) else {
            continue;
        };
        let net = net_name(routed, track.net, track.net_name.as_deref()).unwrap_or("<no net>");
        if poured(net, layer) {
            continue;
        }
        *runs.entry((net, layer)).or_default() +=
            synth_drc::dfm::segment_distance_nm((track.start, track.start), (track.end, track.end));
    }
    if runs.is_empty() {
        return None;
    }
    let mm = |nm: f64| nm / crate::pcb_read::NM_PER_MM;
    let total: f64 = runs.values().sum();
    let mut longest: Vec<_> = runs.iter().collect();
    longest.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
    let mut named: Vec<String> = longest
        .iter()
        .take(NAMED)
        .map(|((net, layer), nm)| format!("net {net} {:.2} mm on {layer}", mm(**nm)))
        .collect();
    if longest.len() > NAMED {
        named.push(format!("and {} more", longest.len() - NAMED));
    }
    Some(format!(
        "signal tracks cut a ground plane, {:.2} mm in all: {}. Route them on the signal layers; \
         a layer that is meant to carry signals is declared as `layers <count> signal \"{}\"`",
        mm(total),
        named.join(", "),
        longest[0].0.1,
    ))
}

fn net_name<'a>(board: &'a PcbBoard, net: Option<u32>, name: Option<&'a str>) -> Option<&'a str> {
    name.or_else(|| {
        net.and_then(|code| board.nets.get(&code))
            .map(String::as_str)
    })
}

/// Area of a closed polygon, in square nanometres.
#[allow(clippy::cast_precision_loss)] // board sizes are exact in f64
fn area(points: &[Point]) -> f64 {
    let next = points.iter().cycle().skip(1);
    let twice: f64 = points
        .iter()
        .zip(next)
        .map(|(a, b)| a.x_nm as f64 * b.y_nm as f64 - b.x_nm as f64 * a.y_nm as f64)
        .sum();
    twice.abs() / 2.0
}

#[cfg(test)]
mod tests {
    use super::{PcbBoard, blocking_reason};

    /// A 20 mm square board of four layers with ground poured on In1.Cu over
    /// `share` of it, the layer of type `kind`, and a track of net SIG on
    /// `layer`.
    fn reason(kind: &str, share: f64, layer: &str, net: &str) -> Option<String> {
        let x = 20.0 * share;
        let board = PcbBoard::parse(&format!(
            "(kicad_pcb (version 20260206) (generator \"pcbnew\")\n\
             (layers (0 \"F.Cu\" signal) (4 \"In1.Cu\" {kind}) (6 \"In2.Cu\" signal) (2 \"B.Cu\" signal) (25 \"Edge.Cuts\" user))\n\
             (gr_rect (start 0 0) (end 20 20) (stroke (width 0.1) (type solid)) (fill no) (layer \"Edge.Cuts\"))\n\
             (zone (net \"GND\") (layer \"In1.Cu\") (connect_pads (clearance 0.2)) (fill yes)\n\
             (polygon (pts (xy 0 0) (xy {x} 0) (xy {x} 20) (xy 0 20))))\n\
             (segment (start 2 5) (end 7 5) (width 0.2) (layer \"{layer}\") (net \"{net}\")))"
        ))
        .expect("the board parses");
        blocking_reason(&board, &board, &[])
    }

    #[test]
    fn a_signal_on_a_ground_plane_blocks() {
        let said = reason("power", 1.0, "In1.Cu", "SIG").expect("a reason");
        assert!(said.contains("net SIG 5.00 mm on In1.Cu"), "{said}");
    }

    #[test]
    fn nothing_else_does() {
        for (kind, share, layer, net, why) in [
            ("power", 1.0, "In2.Cu", "SIG", "a signal layer"),
            ("power", 1.0, "In1.Cu", "GND", "the plane's own net"),
            ("signal", 1.0, "In1.Cu", "SIG", "a layer given to signals"),
            (
                "power",
                0.3,
                "In1.Cu",
                "SIG",
                "ground under one part of the board",
            ),
        ] {
            assert_eq!(reason(kind, share, layer, net), None, "{why}");
        }
    }
}
