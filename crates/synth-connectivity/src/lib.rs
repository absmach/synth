// SPDX-License-Identifier: Apache-2.0

//! Authoritative connectivity derivation for Synth.
//!
//! This crate provides a single source of truth for electrical connectivity
//! across the Synth pipeline: ERC validation, placement, routing, DRC,
//! and netlist export all consume the same [`Connectivity`] derivation.
//!
//! Unlike GUI EDA tools, Synth's connectivity is explicit
//! in the IR — `connect` statements create explicit net endpoints. We
//! don't need geometric union-find over wires because the netlist is
//! already derived by the compiler. This crate wraps the IR netlist with
//! convenient query methods for downstream passes.

#![forbid(unsafe_code)]

pub mod netlist;

use synth_ir::{Board, NetId};

pub use netlist::{Connectivity, Net, NetClass, Terminal};

/// Build the authoritative connectivity from a board's explicit netlist.
/// This is the single connectivity derivation used by ERC, placement, routing,
/// DRC, and export.
pub fn build_connectivity(board: &Board) -> Connectivity {
    let mut conn = Connectivity::new();

    for net in &board.nets {
        conn.add_net(net.id, net.name.clone());

        // Record terminals for this net (topology-only: component + pin)
        for endpoint in &net.endpoints {
            conn.add_terminal(
                net.id,
                Terminal {
                    component: endpoint.component,
                    pin: endpoint.pin,
                    position: None, // Position available after placement via layout
                },
            );
        }
    }

    conn
}

/// Build project-level connectivity for hierarchical/multi-board designs.
/// Stitches together multiple board connectivities via global nets,
/// power nets, and explicit cross-board connections.
pub fn build_project_connectivity(boards: &[&Board]) -> Connectivity {
    let mut conn = Connectivity::new();

    for (board_idx, board) in boards.iter().enumerate() {
        let ns = format!("b{board_idx}_");

        for net in &board.nets {
            let global_net_id = NetId((board_idx as u32) << 24 | net.id.0);
            conn.add_project_net(global_net_id, format!("{ns}{}", net.name), &net.name);

            for endpoint in &net.endpoints {
                conn.add_terminal_on_board(
                    board_idx,
                    global_net_id,
                    Terminal {
                        component: endpoint.component,
                        pin: endpoint.pin,
                        position: None,
                    },
                );
            }
        }
    }

    conn.merge_global_nets(boards);

    conn
}

/// Build connectivity with pin positions from a placement layout.
/// Positions (in mm) come from the layout's component placements;
/// net topology is unchanged from [`build_connectivity`].
pub fn build_connectivity_with_layout(
    board: &Board,
    layout: &synth_layout::Layout,
) -> Connectivity {
    let mut conn = Connectivity::new();

    for net in &board.nets {
        conn.add_net(net.id, net.name.clone());

        for endpoint in &net.endpoints {
            let position = layout.placement(endpoint.component).map(|p| p.center_mm);
            conn.add_terminal(
                net.id,
                Terminal {
                    component: endpoint.component,
                    pin: endpoint.pin,
                    position,
                },
            );
        }
    }

    conn
}

#[cfg(test)]
mod tests {
    use super::*;
    use synth_diagnostics::Span;
    use synth_ir::{Board, ComponentId, Net, NetEndpoint, PinId};

    fn make_project_board(name: &str, nets: &[(&str, &[(u32, u32)])]) -> Board {
        let nets = nets
            .iter()
            .enumerate()
            .map(|(idx, (net_name, endpoints))| Net {
                id: NetId(idx as u32),
                name: (*net_name).into(),
                auto_named: false,
                endpoints: endpoints
                    .iter()
                    .map(|&(component, pin)| NetEndpoint {
                        component: ComponentId(component),
                        pin: PinId(pin),
                        source_span: Span::new(0, 0),
                    })
                    .collect(),
                netclass: None,
                voltage: None,
            })
            .collect();

        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            signal_layers: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: name.into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets,
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    fn make_test_board() -> Board {
        let net1 = Net {
            id: NetId(1),
            name: "SIGNAL".into(),
            auto_named: false,
            endpoints: vec![
                NetEndpoint {
                    component: ComponentId(1),
                    pin: PinId(0),
                    source_span: Span::new(0, 0),
                },
                NetEndpoint {
                    component: ComponentId(2),
                    pin: PinId(0),
                    source_span: Span::new(0, 0),
                },
            ],
            netclass: None,
            voltage: None,
        };
        let net2 = Net {
            id: NetId(2),
            name: "3V3".into(),
            auto_named: false,
            endpoints: vec![
                NetEndpoint {
                    component: ComponentId(1),
                    pin: PinId(2),
                    source_span: Span::new(0, 0),
                },
                NetEndpoint {
                    component: ComponentId(2),
                    pin: PinId(1),
                    source_span: Span::new(0, 0),
                },
            ],
            netclass: None,
            voltage: None,
        };

        Board {
            outline: None,
            schematic_overflow: None,
            placement_spacing_nm: None,
            minimum: synth_ir::DesignMinimum::default(),
            limits: synth_ir::DesignLimits::default(),
            manufacturer_defs: Vec::new(),
            areas: Vec::new(),
            signal_layers: Vec::new(),
            schematic_paper: None,
            groups: Vec::new(),
            legends: false,
            labels: true,
            name: "test".into(),
            layers: 2,
            manufacturer: None,
            revision: None,
            company: None,
            waivers: Vec::new(),
            claims: Vec::new(),
            components: vec![],
            nets: vec![net1, net2],
            diff_pairs: vec![],
            notes: vec![],
            keepouts: vec![],
            no_connects: Vec::new(),
            ground_domains: Vec::new(),
            pours: Vec::new(),
            stackup: None,
            netclasses: vec![],
            buses: vec![],
            modules: vec![],
            variants: vec![],
            required_processes: std::collections::BTreeSet::new(),
            requirements: None,
            source_span: Span::new(0, 0),
        }
    }

    #[test]
    fn connectivity_groups_pins_on_same_net() {
        let board = make_test_board();
        let conn = build_connectivity(&board);

        // U1.PA0 and R1.1 should be on same net (SIGNAL)
        assert!(conn.pins_on_same_net((ComponentId(1), PinId(0)), (ComponentId(2), PinId(0))));

        // U1.VDD and R1.2 should be on same net (3V3)
        assert!(conn.pins_on_same_net((ComponentId(1), PinId(2)), (ComponentId(2), PinId(1))));

        // SIGNAL and 3V3 should be different
        assert!(!conn.pins_on_same_net((ComponentId(1), PinId(0)), (ComponentId(1), PinId(2))));
    }

    #[test]
    fn connectivity_terminals_recorded() {
        let board = make_test_board();
        let conn = build_connectivity(&board);

        let signal_net = conn.net_by_name("SIGNAL").expect("SIGNAL net exists");
        assert_eq!(signal_net.terminals.len(), 2);

        let vdd_net = conn.net_by_name("3V3").expect("3V3 net exists");
        assert_eq!(vdd_net.terminals.len(), 2);
    }

    #[test]
    fn project_connectivity_merges_global_nets_per_name() {
        let b0 = make_project_board(
            "b0",
            &[("GND", &[(1, 2), (2, 2)]), ("3V3", &[(1, 1), (2, 1)])],
        );
        let b1 = make_project_board(
            "b1",
            &[("GND", &[(1, 2), (2, 2)]), ("3V3", &[(1, 1), (2, 1)])],
        );

        let conn = build_project_connectivity(&[&b0, &b1]);

        assert_eq!(
            conn.nets().count(),
            2,
            "GND and 3V3 each merge into one net"
        );
        let gnd = conn
            .net_for_pin(ComponentId(1), PinId(2))
            .expect("GND pin resolves");
        let v33 = conn
            .net_for_pin(ComponentId(1), PinId(1))
            .expect("3V3 pin resolves");
        assert_ne!(gnd, v33, "GND and 3V3 must not be shorted together");
        assert_eq!(conn.terminal_count(gnd), 4);
        assert_eq!(conn.terminal_count(v33), 4);
        assert_eq!(
            conn.net(gnd).expect("GND net exists").class,
            NetClass::Ground
        );
        assert_eq!(
            conn.net(v33).expect("3V3 net exists").class,
            NetClass::Power
        );
        for board in 0..2 {
            assert_eq!(
                conn.net_for_pin_on_board(board, ComponentId(1), PinId(2)),
                Some(gnd)
            );
            assert_eq!(
                conn.net_for_pin_on_board(board, ComponentId(2), PinId(1)),
                Some(v33)
            );
        }
    }

    #[test]
    fn project_connectivity_keeps_board_local_nets_apart() {
        let b0 = make_project_board("b0", &[("SIG", &[(1, 1), (2, 1)])]);
        let b1 = make_project_board("b1", &[("SIG", &[(1, 1), (3, 1)])]);

        let conn = build_project_connectivity(&[&b0, &b1]);

        let b0_sig = conn
            .net_for_pin_on_board(0, ComponentId(1), PinId(1))
            .expect("board 0 SIG pin resolves");
        assert_eq!(
            conn.net_for_pin_on_board(0, ComponentId(2), PinId(1)),
            Some(b0_sig),
            "board 0 keeps its own within-board connection"
        );
        let b1_sig = conn
            .net_for_pin_on_board(1, ComponentId(1), PinId(1))
            .expect("board 1 SIG pin resolves");
        assert_eq!(
            conn.net_for_pin_on_board(1, ComponentId(3), PinId(1)),
            Some(b1_sig),
            "board 1 keeps its own within-board connection"
        );
        assert_ne!(
            b0_sig, b1_sig,
            "same-named local nets on different boards must not merge"
        );
        assert!(!conn.pins_on_same_net_on_board(
            0,
            (ComponentId(1), PinId(1)),
            (ComponentId(3), PinId(1))
        ));
        assert!(!conn.pins_on_same_net_on_board(
            1,
            (ComponentId(1), PinId(1)),
            (ComponentId(2), PinId(1))
        ));
        assert_eq!(
            conn.net_for_pin(ComponentId(1), PinId(1)),
            None,
            "board-ambiguous lookup must not guess another board's net"
        );
    }

    #[test]
    fn a_single_board_net_that_looks_prefixed_is_left_alone() {
        // `b1_GND` is a declared name here, not a project display prefix: it
        // must not be classified or merged as GND.
        let board = make_project_board("a", &[("b1_GND", &[(1, 0)]), ("GND", &[(2, 0)])]);
        let conn = build_connectivity(&board);
        let odd = conn
            .nets()
            .find(|n| n.name == "b1_GND")
            .expect("the net keeps its declared name");
        assert_ne!(odd.class, NetClass::Ground);
        assert_eq!(conn.nets().filter(|n| n.name == "GND").count(), 1);
    }
}
