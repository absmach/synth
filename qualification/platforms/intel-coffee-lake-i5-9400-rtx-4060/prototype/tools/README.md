# Prototype-local helpers

These tools encode board-specific orchestration and should remain beside the
prototype until their reusable behavior has a stable Synth API:

- `generate_desktop_board.py` builds this prototype's source and placement
  inputs from its chosen parts and design notes.
- `route_batched.py`, `routing_order.txt`, and the KRT override files define
  bounded routing attempts for this specific board.
- `add_ground_planes.py` and `merge_same_board_copper.py` are KiCad artifact
  operations used by the prototype's documented routing workflow.
- `verify_netlist_parity.py` compares this board's lowered Synth endpoints to
  KiCad pad/net assignments; the package manifest binds its output to exact
  source, board, and DRC hashes.
- `placement.toml` is retained as the board's older routing/placement input
  record; the current paired source sidecar is one directory above.

Generic footprint-library discovery belongs in Synth and is covered by a
regression test in `synth-layout`. More motherboard-specific electrical gates
(connector pin maps, real rail sources, coupling requirements, and placeholder
rejection) remain to be migrated and tested before this prototype is a
qualification-ready design.
