// SPDX-License-Identifier: Apache-2.0

//! KiCad 8 export for the Synth EDA compiler.
//!
//! Consumes a [`synth_ir::Board`] and writes a self-contained KiCad
//! project directory:
//!
//! ```text
//! <out>/
//!   <board>.kicad_pro       project metadata (JSON)
//!   <board>.kicad_sch       schematic (s-expression)
//!   <board>.kicad_sym       embedded symbol library (s-expression)
//!   bom.csv                 bill of materials
//! ```
//!
//! Design properties the exporter holds to per plan §0.1 and §6.2:
//!
//! 1. **Deterministic UUIDs.** Every entity (sheet, symbol instance,
//!    wire) receives a uuid v5 derived from a stable name. Re-running
//!    the exporter on identical IR produces byte-identical output —
//!    no diff churn.
//! 2. **Embedded symbol library.** Synth does not import KiCad's
//!    public symbol libraries (that would re-couple us to upstream).
//!    Instead we synthesize a minimal `.kicad_sym` file per project
//!    by walking the registry parts referenced in the IR.
//! 3. **One-way.** KiCad is the destination, not the source. The
//!    exporter never reads `.kicad_*` files.
//!
//! Phase 4 V1 layout choices that are intentional placeholders:
//!
//! - Components placed in a horizontal row, 25.4 mm apart, all on
//!   schematic page 1.
//! - Symbols drawn as rectangles with pins evenly spaced on the
//!   left side regardless of pin direction.
//! - Wires drawn as star topology per net (first endpoint to each
//!   other endpoint, no orthogonal routing).
//!
//! ELK-driven auto-layout, real symbol artwork, and orthogonal wire
//! routing are Phase 4.5+.

#![forbid(unsafe_code)]
// `build_footprint_instance` (pcb.rs) is intentionally a long, linear
// s-expression builder; splitting it would obscure the 1:1 mapping to the
// KiCad file format.
#![allow(clippy::too_many_lines)]

mod alternates;
mod bom;
pub mod copper;
mod erc_validate;
mod export;
mod fab;
mod fan_out;
mod field_clear;
pub mod import;
pub mod manufacturing;
mod mask_windows;
pub mod model_layout;
pub mod multisheet;
mod pcb;
pub use pcb::{PcbBuildError, build_pcb, class_width_mm, declared_pair_geometry};
pub mod pin_reconcile;
mod pnp;
pub mod project_import;
pub use project_import::{
    IMPORT_REPORT_SUFFIX, ImportReport, ImportedPart, ProjectImportError, ProjectImportRequest,
    SkippedItem, WrittenFootprint, board_extent_mm, import_kicad_project,
};
mod sch_svg;
pub mod schem_erc;
pub mod schematic;
pub mod sexp;
mod silk_labels;
mod symbol_lib;
mod turned_copy;
pub use synth_pcb::uuid_v5;

pub use erc_validate::{
    ERC_STAGE, KicadErcItem, KicadErcViolation, NativeErcOutcome, run_kicad_erc,
};
pub use export::{
    ExportError, ExportResult, SchematicExportResult, Sidecars, export, export_for_design,
    export_pcb_only, export_schematic_only, export_with_placement, export_with_sidecar,
    export_with_sidecar_and_routing_order, export_with_sidecars,
    export_with_sidecars_and_routing_order, export_with_sidecars_default, fixed_placement,
    kicad_design_rules, kicad_net_classes, placement_candidates, placement_for_export,
    placement_is_fixed, repacked_placement_candidates,
};
pub use pcb::silk_label_overlaps;
pub use sch_svg::{SvgExportError, run_kicad_svg_export};

/// Configure exporter worker-count compatibility for the CLI's shared jobs
/// option. The RP2350 repair loop is intentionally deterministic and performs
/// its candidate selection serially; routing itself uses the configured Rayon
/// pool where applicable.
pub fn set_worker_threads(_n: usize) {}

pub use fab::{FabArtifacts, FabError, FabRequest, run as run_fab};
pub use import::{IMPORTER_VERSION, ImportError, NormalisedRecord, import_project};
pub use manufacturing::{
    AppliedCorrection, BundleManifest, CplResult, ManufacturingError, PlacementCorrection,
    build_bundle_manifest, build_jlcpcb_bom_csv, build_jlcpcb_cpl_csv,
};
pub use pin_reconcile::physical_terminal;
pub use pnp::build_pnp_csv;
pub use schem_erc::{
    SchemErcConfig, attach_locations as attach_schem_erc_locations, check as check_schem_erc,
    check_sheets as check_schem_erc_sheets,
    check_sheets_with_config as check_schem_erc_sheets_with_config,
    check_with_config as check_schem_erc_with_config,
};
pub use symbol_lib::build_pwr_flag_fallback;
