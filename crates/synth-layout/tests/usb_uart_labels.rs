// SPDX-License-Identifier: Apache-2.0

//! No foreign wire may cross a net label on the USB-C dual UART board.
//!
//! A pin corridor carved outward from one pin used to open every other pin's
//! label stub, so a ground trunk ran down the label column and crossed each
//! stub (absmach/synth#203). The router re-marks the label rectangles after
//! the corridors, and this test is the board-level guard.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use synth_ir::Board;
use synth_layout::route::net_label_rect;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn usb_uart() -> Board {
    let path = workspace_root().join("qualification/class-b/usb-uart/usb_uart.synth");
    let source = std::fs::read_to_string(&path).expect("read usb-uart");
    let file = path.display().to_string();
    let parse = synth_parser::parse(&source, file.clone());
    let ast = parse.ast.expect("parse usb-uart");
    let registry =
        synth_registry::load_dir(&workspace_root().join("registry/parts")).expect("registry loads");
    synth_ir::lower(&ast, &registry, &file)
        .board
        .expect("lower usb-uart")
}

/// Whether an orthogonal segment passes through the interior of `rect`.
fn segment_hits_rect(a: (f64, f64), b: (f64, f64), rect: (f64, f64, f64, f64)) -> bool {
    const EPS: f64 = 0.01;
    let (x0, y0, x1, y1) = rect;
    if (a.1 - b.1).abs() < EPS {
        let y = a.1;
        let (lo, hi) = (a.0.min(b.0), a.0.max(b.0));
        y > y0 + EPS && y < y1 - EPS && hi > x0 + EPS && lo < x1 - EPS
    } else if (a.0 - b.0).abs() < EPS {
        let x = a.0;
        let (lo, hi) = (a.1.min(b.1), a.1.max(b.1));
        x > x0 + EPS && x < x1 - EPS && hi > y0 + EPS && lo < y1 - EPS
    } else {
        false
    }
}

#[test]
fn no_foreign_wire_crosses_a_net_label_on_the_usb_uart() {
    let board = usb_uart();
    let layout = synth_layout::layout(&board);
    let placements: HashMap<_, _> = layout.components.iter().map(|p| (p.id, p)).collect();
    let mut hits = Vec::new();
    for wire in &layout.wires {
        for label in &layout.net_labels {
            if label.net == wire.net {
                continue;
            }
            let Some((x0, y0, x1, y1)) = net_label_rect(
                &board,
                &label.label,
                label.component,
                label.pin,
                &placements,
                label.spot,
            ) else {
                continue;
            };
            // `net_label_rect` includes the flag's box and arrow (3 mm total);
            // the glyphs start 1.5 mm inside each end.
            let rect = (x0 + 1.5, y0, x1 - 1.5, y1);
            for seg in wire.points.windows(2) {
                if segment_hits_rect(seg[0], seg[1], rect) {
                    hits.push(format!(
                        "net {:?} ({}) {:?}->{:?} crosses label {} of net {:?} ({}) at {rect:?}",
                        wire.net,
                        board.net(wire.net).map_or("?", |n| n.name.as_str()),
                        seg[0],
                        seg[1],
                        label.label,
                        label.net,
                        board.net(label.net).map_or("?", |n| n.name.as_str()),
                    ));
                }
            }
        }
    }
    assert!(hits.is_empty(), "{}", hits.join("\n"));
}
