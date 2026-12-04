# Prompt for this revision

For PR https://github.com/absmach/synth/pull/386:

- Ensure all components have a 3D model file.
- No need to have everything on the silkscreen; only notable text should be there.
- USB-C should be close to the edge, same as the other connectors.
- Try and make the board compact.
- Resolve https://github.com/absmach/synth/pull/386#issuecomment-7409831509.

# Engineering brief used for the run

1. Keep the USB-C powered STM32G030 + BME680 + 24LC256 design and the CH340C
   bridge. The earlier no-USB variant is not this revision.
2. Make the board release through the Synth route/DRC gates. Commit the routed
   KiCad board, not an unrouted export.
3. Put the USB-C receptacle on the same board edge as the JST power input, with
   its mating face outward and its courtyard no deeper than the other edge
   connectors.
4. Hide passive reference designators on the silkscreen; keep connectors, ICs,
   the reset switch, test points and mounting-hole references where useful.
5. Compact the outline without breaking the route.
6. Commit the reports and export that correspond to the committed board:
   routing record, quality/evidence, KiCad DRC, KiCad ERC, BOM/CPL
   reconciliation.
7. Keep the prompt-to-PCB provenance: this prompt, the tool-call record and the
   MCP export trace.
