// SPDX-License-Identifier: Apache-2.0

//! Component registry: part definitions for SynthSpec.
//!
//! A *part* is a concrete electronic component identified by a string
//! id (`rp2350`, `atecc608`, `c_generic_0402`). Each part declares its
//! kind (`mcu`, `secure_element`, `capacitor`), its pins with
//! electrical types and semantic capabilities, and optional
//! required-support-circuitry metadata.
//!
//! The format is hand-authored TOML; see `registry/parts/**/*.synth.toml`
//! for the canonical examples. The registry is intentionally
//! clean-slate rather than referencing upstream KiCad libraries —
//! every byte that flows through the Synth compiler must be owned and
//! understood by Synth, per the compiler-centric thesis.
//!
//! Phase 3 scope: seed corpus + loader + structural validation +
//! lookup API used by `synth-validate`. Footprint geometry and
//! schematic symbol drawing are deferred to later phases (the registry
//! today carries only the *logical* model — pin names, numbers, types,
//! capabilities — not the geometric one).

#![forbid(unsafe_code)]

mod capability;
mod kicad_pin_check;
pub use kicad_pin_check::{kicad_pin_names, kicad_pin_numbers, kicad_symbol_lookup};
mod loader;
pub mod package;
mod part;
pub mod platform;
pub mod qualify;
pub mod reference_modules;
mod registry;
pub mod search;
pub mod vector_search;

pub use capability::{ElectricalType, PinCapability};
pub use loader::{
    LoadError, LoadResult, LoadWarning, Stamp, create_part_stub, embedded_registry, load_dir,
    load_from_strs, load_tiered, load_user_overlay, shipped_registry_dir, user_registry_dir,
    write_embedded_seed,
};
pub use part::{
    FootprintDimensions, FootprintMount, InternalPull, LabelSide, Lifecycle, MatingFace,
    OperatingConditions, Part, PartId, Pin, PinDrive, PinGate, PinNumber, PinPwm, Provenance,
    ProvenanceReference, ProvenanceSource, RequiredDecoupling, SpiceDialect, SpiceModel,
};
pub use platform::{
    CapabilityGap, EvidenceLevel, PlatformCapabilityManifest, PlatformCapabilityMatch,
    PlatformInterface, PlatformKeepout, PlatformPart, PlatformQuery, PlatformRole, PlatformSignal,
    search_platform_capabilities,
};

/// Clean-room EasyEDA → KiCad footprint converter (Phase 15, R15.4).
pub mod easyeda;
pub mod footprint_svg;
pub mod overlay;
pub use easyeda::{
    EasyEdaComponent, extract_pins, generate_part_toml, parse_easyeda, to_kicad_mod,
};
pub use footprint_svg::{
    Pad, ParsedFootprint, parse_component_svg, to_kicad_mod as svg_to_kicad_mod,
};
pub use overlay::{PartTomlMode, part_to_toml, quoted};
pub use qualify::{
    Check, CheckStatus, Finding, FindingLevel, FootprintFacts, LcscLookup, LcscRecord, NameLookup,
    PadFacts, PadSide, PartQualification, QualificationReport, SymbolFacts, check_lcsc_record,
    nearest_names, qualify_part, qualify_registry, with_lcsc_checks,
};
pub use registry::Registry;
pub use search::{normalize_kind, search as search_parts};
pub use vector_search::{VectorSearchIndex, VectorSearchResult};
