//! Poured copper kept clear of a window that bares pads of several nets.
//!
//! A solder jumper draws one window in the solder mask across both of its
//! pads, so that a blob of solder can join them. Copper of a third net
//! beside that window is a place for the same blob to reach: KiCad reports
//! a pour within the mask's smallest web of the window as bridged with the
//! pads. A pour is laid by its clearance to copper and knows nothing of
//! mask, so the export tells it: a rule area over each such window, a web
//! wider than the window, where no pour may be. Tracks, vias and pads are
//! untouched by it, and a part whose windows each bare one net gets none.

// Board coordinates are nanometres well inside what an f64 holds exactly.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "nanometre board coordinates fit an f64 exactly"
)]

use synth_drc::pcb_read::{Footprint, PcbBoard};

/// The smallest web of solder mask the export asks a board for: what the
/// board's own setup is written with.
const MASK_WEB_NM: i64 = 100_000;
/// How far beyond the mask's smallest web a pour stays from the window, so
/// that a figure at the limit does not turn on rounding.
const BEYOND_WEB_NM: i64 = 50_000;

/// The board with a rule area, shut to poured copper, over every window in
/// the solder mask that bares pads of more than one net. `None` when the
/// board has none, or cannot be read.
#[must_use]
pub fn apply(pcb_text: &str, project: &uuid::Uuid) -> Option<String> {
    use std::fmt::Write as _;
    let board = PcbBoard::parse(pcb_text).ok()?;
    let grow = MASK_WEB_NM + BEYOND_WEB_NM;
    let mut zones = String::new();
    for footprint in &board.footprints {
        let name = &footprint.reference;
        if name.is_empty() || name.contains(['\'', '"', '\\']) {
            continue;
        }
        for (at, (layer, window)) in windows(footprint).into_iter().enumerate() {
            if nets_under(&board, footprint, window, &layer) < 2 {
                continue;
            }
            let [x1, y1, x2, y2] = window;
            let corners = [
                (x1 - grow, y1 - grow),
                (x2 + grow, y1 - grow),
                (x2 + grow, y2 + grow),
                (x1 - grow, y2 + grow),
            ];
            let points: String = corners
                .iter()
                .map(|&(x, y)| {
                    let (bx, by) = to_board(footprint, x as f64, y as f64);
                    format!(
                        "(xy {} {})",
                        synth_geometry::nm_to_mm(bx),
                        synth_geometry::nm_to_mm(by)
                    )
                })
                .collect::<Vec<_>>()
                .join(" ");
            let key = format!("{name}:{at}");
            let uuid = crate::uuid_v5::derive_entity_uuid(project, "mask-window-rule-area", &key);
            let _ = writeln!(
                zones,
                "\t(zone (net 0) (net_name \"\") (layers \"{layer}\") (uuid \"{uuid}\") (name \"window {name}\") (hatch edge 0.5)\n\t\t(keepout (tracks allowed) (vias allowed) (pads allowed) (copperpour not_allowed) (footprints allowed))\n\t\t(polygon (pts {points}))\n\t)"
            );
        }
    }
    if zones.is_empty() {
        return None;
    }
    let close = pcb_text.trim_end().rfind(')')?;
    let mut pcb = pcb_text[..close].trim_end().to_string();
    pcb.push('\n');
    pcb.push_str(&zones);
    pcb.push_str(")\n");
    Some(pcb)
}

/// A point of the footprint's own frame, in nanometres, on the board.
fn to_board(footprint: &Footprint, x: f64, y: f64) -> (i64, i64) {
    let (sin, cos) = footprint.rotation_deg.to_radians().sin_cos();
    (
        footprint.at.x_nm + (x * cos + y * sin).round() as i64,
        footprint.at.y_nm + (-x * sin + y * cos).round() as i64,
    )
}

/// A point of the board in the footprint's own frame.
fn to_local(footprint: &Footprint, x: i64, y: i64) -> (f64, f64) {
    let (sin, cos) = footprint.rotation_deg.to_radians().sin_cos();
    let (dx, dy) = (
        (x - footprint.at.x_nm) as f64,
        (y - footprint.at.y_nm) as f64,
    );
    (dx * cos - dy * sin, dx * sin + dy * cos)
}

/// How many nets have a pad of the footprint under the window, on the
/// copper layer the window bares.
fn nets_under(board: &PcbBoard, footprint: &Footprint, window: [i64; 4], layer: &str) -> usize {
    let mut nets: Vec<String> = footprint
        .pads
        .iter()
        .filter(|pad| pad.layers.iter().any(|l| l == layer || l == "*.Cu"))
        .filter(|pad| {
            let ((offset_x, offset_y), (width, height)) = pad.bbox.unwrap_or(((0, 0), pad.size_nm));
            let (sin, cos) = pad.angle_deg.to_radians().sin_cos();
            let (x, y) = to_local(footprint, pad.at.x_nm, pad.at.y_nm);
            // The pad bbox and angle are in the footprint's local frame.
            // Rotate its centre and half-extents so elongated pads and custom
            // pad geometry are not missed at the window edge.
            let x = x + (offset_x as f64 * cos + offset_y as f64 * sin);
            let y = y + (-offset_x as f64 * sin + offset_y as f64 * cos);
            let half_width = width as f64 / 2.0;
            let half_height = height as f64 / 2.0;
            let reach_x = cos.abs() * half_width + sin.abs() * half_height;
            let reach_y = sin.abs() * half_width + cos.abs() * half_height;
            x >= window[0] as f64 - reach_x
                && x <= window[2] as f64 + reach_x
                && y >= window[1] as f64 - reach_y
                && y <= window[3] as f64 + reach_y
        })
        .filter_map(|pad| {
            pad.net
                .and_then(|code| board.nets.get(&code).cloned())
                .or_else(|| pad.net_name.clone())
        })
        .filter(|net| !net.is_empty())
        .collect();
    nets.sort();
    nets.dedup();
    nets.len()
}

/// The windows a footprint draws in the solder mask: the copper layer each
/// bares, and its box in the footprint's own frame, in nanometres.
fn windows(footprint: &Footprint) -> Vec<(String, [i64; 4])> {
    let source = footprint.source.as_str();
    let mut found = Vec::new();
    for kind in ["(fp_line", "(fp_rect", "(fp_poly"] {
        let mut from = 0;
        while let Some(at) = source[from..].find(kind) {
            let start = from + at;
            let end = block_end(source, start);
            from = end.max(start + kind.len());
            let block = &source[start..end];
            let side = if block.contains("(layer \"F.Mask\")") {
                "F.Cu"
            } else if block.contains("(layer \"B.Mask\")") {
                "B.Cu"
            } else {
                continue;
            };
            let points = points_nm(block);
            if points.len() < 2 {
                continue;
            }
            let half =
                number_after(block, "(width ").map_or(0, |w| synth_geometry::mm_to_nm(w) / 2);
            let xs = points.iter().map(|p| p.0);
            let ys = points.iter().map(|p| p.1);
            found.push((
                side.to_string(),
                [
                    xs.clone().min().unwrap_or(0) - half,
                    ys.clone().min().unwrap_or(0) - half,
                    xs.max().unwrap_or(0) + half,
                    ys.max().unwrap_or(0) + half,
                ],
            ));
        }
    }
    found
}

/// Where the bracketed block that opens at `start` closes.
fn block_end(source: &str, start: usize) -> usize {
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut escaped = false;
    for (offset, c) in source[start..].char_indices() {
        if quoted {
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '(' => depth += 1,
            ')' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return start + offset + 1;
                }
            }
            _ => {}
        }
    }
    source.len()
}

/// The number written after `key`.
fn number_after(block: &str, key: &str) -> Option<f64> {
    let rest = &block[block.find(key)? + key.len()..];
    rest.split([' ', ')', '\n', '\t'])
        .find(|w| !w.is_empty())?
        .parse()
        .ok()
}

/// Every point a drawing names: `(start x y)`, `(end x y)` and `(xy x y)`.
fn points_nm(block: &str) -> Vec<(i64, i64)> {
    let mut points = Vec::new();
    for key in ["(start ", "(end ", "(xy "] {
        let mut from = 0;
        while let Some(at) = block[from..].find(key) {
            let rest = &block[from + at + key.len()..];
            from += at + key.len();
            let mut words = rest.split([' ', ')', '\n', '\t']).filter(|w| !w.is_empty());
            let (Some(x), Some(y)) = (
                words.next().and_then(|w| w.parse::<f64>().ok()),
                words.next().and_then(|w| w.parse::<f64>().ok()),
            ) else {
                continue;
            };
            points.push((synth_geometry::mm_to_nm(x), synth_geometry::mm_to_nm(y)));
        }
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(second_net: &str, window_layer: &str, turned: f64) -> String {
        format!(
            "(kicad_pcb (version 20240108) (generator \"test\")\n(layers (0 \"F.Cu\" signal) (31 \"B.Cu\" signal))\n(net 0 \"\") (net 1 \"A\") (net 2 \"B\")\n(footprint \"lib:Jumper_NC\" (layer \"B.Cu\") (at 50 50 {turned}) (property \"Reference\" \"RP1\")\n(fp_line (start -1 0) (end 1 0) (stroke (width 1.2) (type solid)) (layer \"{window_layer}\"))\n(fp_line (start -2 -1) (end 2 -1) (stroke (width 0.1) (type solid)) (layer \"B.SilkS\"))\n(pad \"1\" smd roundrect (at -0.9675 0 {turned}) (size 1.295 1.4) (layers \"B.Cu\" \"B.Mask\") (net 1 \"A\"))\n(pad \"2\" smd roundrect (at 0.9675 0 {turned}) (size 1.295 1.4) (layers \"B.Cu\" \"B.Mask\") (net {second_net}))\n)\n)\n"
        )
    }

    /// The window of a jumper bares both of its nets: no pour may come
    /// within the mask's web of it, on the copper layer under that mask.
    #[test]
    fn a_window_over_pads_of_two_nets_is_shut_to_poured_copper() {
        let pcb = apply(&board("2 \"B\"", "B.Mask", 0.0), &uuid::Uuid::nil()).expect("an area");
        assert!(pcb.contains("(name \"window RP1\")"), "{pcb}");
        assert!(pcb.contains("(layers \"B.Cu\")"), "{pcb}");
        assert!(pcb.contains("(copperpour not_allowed)"), "{pcb}");
        assert!(pcb.contains("(tracks allowed)"), "{pcb}");
        assert_eq!(
            pcb.matches("(name \"window RP1\")").count(),
            1,
            "silk draws no window"
        );
        assert!(PcbBoard::parse(&pcb).is_ok(), "the board still reads");
        // The line runs from 49 to 51 mm and is 1.2 mm wide; the area is that
        // box and the web and its margin beyond.
        let grow = synth_geometry::nm_to_mm(MASK_WEB_NM + BEYOND_WEB_NM);
        let corner = format!("(xy {} {})", 49.0 - 0.6 - grow, 50.0 - 0.6 - grow);
        assert!(pcb.contains(&corner), "{corner}: {pcb}");
    }

    /// Turned a quarter, the same window lies along the other axis.
    #[test]
    fn a_turned_part_has_its_window_where_the_part_is() {
        let pcb = apply(&board("2 \"B\"", "B.Mask", -90.0), &uuid::Uuid::nil()).expect("an area");
        let grow = synth_geometry::nm_to_mm(MASK_WEB_NM + BEYOND_WEB_NM);
        let xs = [50.0 - 0.6 - grow, 50.0 + 0.6 + grow];
        assert!(
            xs.iter().all(|x| pcb.contains(&format!("(xy {x} "))),
            "{pcb}"
        );
    }

    /// A window over one net, and one that is not in the mask, bridge
    /// nothing.
    #[test]
    fn a_window_over_one_net_gets_no_area() {
        assert!(apply(&board("1 \"A\"", "B.Mask", 0.0), &uuid::Uuid::nil()).is_none());
        assert!(apply(&board("2 \"B\"", "B.Fab", 0.0), &uuid::Uuid::nil()).is_none());
    }
}
