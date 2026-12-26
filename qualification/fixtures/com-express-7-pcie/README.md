# COM Express 7 PCIe channel graph

This fixture captures the source graph for Antmicro's documented COM Express 7
baseboard OCuLink x4 interface. The pinned upstream revision is
[`4811fd8491dbe0cbbb738e127d3f7d1d6c1f8126`](https://github.com/antmicro/com-express-7-baseboard/tree/4811fd8491dbe0cbbb738e127d3f7d1d6c1f8126),
licensed under Apache-2.0. The original project README and license are retained
under `source/`; `SOURCE.SHA256SUMS` binds every included source file.
The exact Amphenol footprint is included from the pinned
[`antmicro/hardware-components` revision `372d1883e5f820588213cee4fb3d2a49286a5b3b`](https://github.com/antmicro/hardware-components/tree/372d1883e5f820588213cee4fb3d2a49286a5b3b),
also Apache-2.0; its license is retained separately in `source/`.

The expected graph maps connector J4's four TX pairs, four RX pairs, and
reference clock to the exact KiCad net names and pin numbers in the OCuLink
sheet. `scripts/check_pcie_graph_fixture.py` asks KiCad to regenerate the
hierarchical netlist, checks the source hashes and J4's exact Amphenol MPN,
then rejects a disconnected lane pin and a polarity swap. The source graph
also links lane nets to the PCIe redriver and COM Express module hierarchy.
The command prints a JSON evidence record with the pinned upstream revision,
source-manifest digest, KiCad version, mutation results, and a normalized
netlist digest. Its timestamp and checkout-specific source path are removed
before hashing, so repeated exports of the same source/tool pair have the
same digest.

This is a channel-graph fixture. It does not include Antmicro's 64 MB PCB or
reuse its routed copper. The bounded MCP qualification builds a separate
two-connector OCuLink coupon and obtains candidate copper, but KiCad DRC finds
four connector-pad-to-mounting-hole clearance errors. The release gate rejects
the coupon and emits no fabrication outputs. It therefore does not establish
a manufacturable PCIe route, electrical timing, signal integrity, or
motherboard qualification; those checks remain open under #702.
