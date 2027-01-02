// SPDX-License-Identifier: Apache-2.0

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::capability::PinCapability;
use crate::part::{Part, PartId};
use crate::registry::Registry;

/// Errors surfaced when loading a registry directory.
#[derive(Debug, Error)]
pub enum LoadError {
    #[error("could not read directory {path}: {source}")]
    ReadDir {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("could not read part file {path}: {source}")]
    ReadFile {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("could not parse part file {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },

    #[error("part {path}: id `{found}` does not match filename `{expected}`")]
    IdMismatch {
        path: PathBuf,
        found: String,
        expected: String,
    },

    #[error("part {path}: duplicate pin name `{name}`")]
    DuplicatePinName { path: PathBuf, name: String },

    #[error("part {path}: duplicate pin number `{number}`")]
    DuplicatePinNumber { path: PathBuf, number: String },

    #[error(
        "part {path}: pin `{pin}` declares capability `{capability:?}` which requires electrical \
         type `{required:?}` but pin has `{actual:?}`"
    )]
    CapabilityElectricalMismatch {
        path: PathBuf,
        pin: String,
        capability: PinCapability,
        required: crate::ElectricalType,
        actual: crate::ElectricalType,
    },

    #[error("registry has duplicate part id `{id}` at {path:?}")]
    DuplicatePartId { id: String, path: PathBuf },

    #[error(
        "user overlay part `{id}` revision {overlay_revision} is older than shipped revision {shipped_revision} at {path}; refresh the overlay before using it"
    )]
    StaleOverlay {
        id: String,
        overlay_revision: u32,
        shipped_revision: u32,
        path: PathBuf,
    },

    #[error(
        "part {path}: kicad_symbol `{kicad_symbol}` does not declare \
         pin number `{registry_number}` (registry pin `{registry_pin}`). \
         Schematic and PCB would talk to different physical pins."
    )]
    KicadPinMismatch {
        path: PathBuf,
        kicad_symbol: String,
        registry_pin: String,
        registry_number: String,
    },

    #[error(
        "part {path}: kicad_symbol `{kicad_symbol}` disagrees about pad \
         `{registry_number}`: {detail}. A rail and a signal would meet \
         on that pad."
    )]
    KicadPinRoleMismatch {
        path: PathBuf,
        kicad_symbol: String,
        registry_number: String,
        detail: String,
    },

    #[error(
        "part {path}: invalid operating conditions (min_voltage_v {min} > max_voltage_v {max})"
    )]
    InvalidOperatingConditions { path: PathBuf, min: f64, max: f64 },

    #[error(
        "part {path}: invalid operating conditions (ambient_min_c {min} > ambient_max_c {max})"
    )]
    InvalidAmbientRange { path: PathBuf, min: f64, max: f64 },

    #[error("part {path}: value_tolerance_pct {pct} is not a percent above 0 and below 100")]
    InvalidValueTolerance { path: PathBuf, pct: f64 },

    #[error("part {path}: invalid footprint dimensions ({message})")]
    InvalidFootprintDimensions { path: PathBuf, message: String },

    #[error(
        "part {path}: required_decoupling names pin `{pin}`, which the part does not have; \
         a rule on a missing pin is never checked"
    )]
    UnknownDecouplingPin { path: PathBuf, pin: String },

    #[error("part {path}: invalid [spice] model ({message})")]
    InvalidSpiceModel { path: PathBuf, message: String },

    #[error("part {path}: invalid platform or provenance metadata ({message})")]
    InvalidPlatformMetadata { path: PathBuf, message: String },

    #[error("part {path}: invalid [pins.drive] on pin `{pin}` ({message})")]
    InvalidPinDrive {
        path: PathBuf,
        pin: String,
        message: String,
    },

    #[error("part {path}: invalid [pins.pwm] on pin `{pin}` ({message})")]
    InvalidPinPwm {
        path: PathBuf,
        pin: String,
        message: String,
    },

    #[error("part {path}: invalid [pins.gate] on pin `{pin}` ({message})")]
    InvalidPinGate {
        path: PathBuf,
        pin: String,
        message: String,
    },
}

/// Recursively load every `*.synth.toml` file under `root` into a
/// [`Registry`]. Files are validated structurally (no duplicate pin
/// names/numbers; declared capabilities are compatible with the
/// declared electrical type; the part `id` matches the filename
/// stem) at load time. Logical conflicts across parts (e.g. duplicate
/// `PartId`) are caught at insert time.
pub fn load_dir(root: &Path) -> Result<Registry, LoadError> {
    load_from_source_iter(collect_paths(root)?.into_iter().map(|p| read_source(&p)))
}

/// Gather every `*.synth.toml` file (recursively) under `root`,
/// sorted for deterministic ordering. Contents are read one file at
/// a time by the loaders (`read_source`): retaining every part text
/// for the whole load kept ~1 MB of strings alive alongside the
/// parsed registry for no benefit.
fn collect_paths(root: &Path) -> Result<Vec<PathBuf>, LoadError> {
    let mut paths = Vec::new();
    walk(root, &mut paths)?;
    paths.sort();
    Ok(paths)
}

/// The part files under some directories as they were at one moment: two equal
/// stamps mean that loading the directories gives the same registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamp(Vec<(PathBuf, std::time::SystemTime, u64)>);

impl Stamp {
    /// Look at every part file under `roots`; a root that is missing has none.
    /// `None` when a file cannot be read, or changed so short ago that a second
    /// change could carry the same time.
    #[must_use]
    pub fn of(roots: &[&Path]) -> Option<Self> {
        const SETTLED: std::time::Duration = std::time::Duration::from_secs(2);
        let mut files = Vec::new();
        for root in roots.iter().filter(|root| root.exists()) {
            for path in collect_paths(root).ok()? {
                let meta = std::fs::metadata(&path).ok()?;
                let changed = meta.modified().ok()?;
                if changed.elapsed().ok()? < SETTLED {
                    return None;
                }
                files.push((path, changed, meta.len()));
            }
        }
        Some(Self(files))
    }
}

fn read_source(path: &Path) -> Result<(PathBuf, String), LoadError> {
    let bytes = std::fs::read_to_string(path).map_err(|source| LoadError::ReadFile {
        path: path.to_path_buf(),
        source,
    })?;
    Ok((path.to_path_buf(), bytes))
}

/// Load a registry from in-memory `(filename, toml_contents)` pairs
/// without touching the filesystem. Used by WASM targets where
/// `std::fs` is unavailable: the seed registry is bundled into the
/// binary via `include_str!`.
///
/// The `filename` is used purely for diagnostic messages and the
/// id-matches-filename validation; it does not have to exist on
/// disk. The convention is to pass the bare basename
/// (`"rp2350.synth.toml"`), but any string with `.synth.toml`
/// suffix works.
pub fn load_from_strs(sources: &[(&str, &str)]) -> Result<Registry, LoadError> {
    load_from_source_iter(
        sources
            .iter()
            .map(|(name, body)| Ok((PathBuf::from(name), (*body).to_string()))),
    )
}

/// Every seed `*.synth.toml`, generated at build time as
/// `(repo-relative path, contents)` pairs by `build.rs` (absolute
/// `include_str!` paths; a proc-macro dir-embedder silently embeds
/// nothing across `../..` segments).
mod seed_embed {
    include!(concat!(env!("OUT_DIR"), "/seed_registry.rs"));
}

/// The seed (Tier-1) registry compiled into the binary, parsed once.
/// Lets CLI runs outside a synth checkout resolve every shipped part
/// without a `registry/parts` directory on disk.
///
/// # Panics
/// Only if the embedded seed fails to parse — impossible for the
/// shipped tree (load-tested at build time by the seed tests); a
/// panic here is a build bug, not a runtime condition.
pub fn embedded_registry() -> &'static Registry {
    static EMBEDDED: std::sync::OnceLock<Registry> = std::sync::OnceLock::new();
    EMBEDDED.get_or_init(|| {
        load_from_strs(seed_embed::SEED_FILES)
            .unwrap_or_else(|e| panic!("embedded seed registry must always parse: {e}"))
    })
}

fn load_from_source_iter<I>(sources: I) -> Result<Registry, LoadError>
where
    I: Iterator<Item = Result<(PathBuf, String), LoadError>>,
{
    let mut registry = Registry::new();
    for source in sources {
        let (path, bytes) = source?;
        let part: Part = toml::from_str(&bytes).map_err(|source| LoadError::Parse {
            path: path.clone(),
            source,
        })?;
        validate_part(&path, &part)?;

        if registry.lookup(part.id.as_str()).is_some() {
            return Err(LoadError::DuplicatePartId {
                id: part.id.as_str().to_string(),
                path,
            });
        }
        registry.insert(part);
    }
    add_compatibility_aliases(&mut registry);
    Ok(registry)
}

/// Keep common agent/vendor spellings usable when the canonical registry part
/// already exists. The alias receives the complete canonical pin model and
/// footprint, so it is not an unverified bounding-box fallback.
fn add_compatibility_aliases(registry: &mut Registry) {
    for (alias, canonical) in [("rp2350a", "rp2350"), ("w25q128_qspi", "w25q128_flash")] {
        if registry.lookup(alias).is_none()
            && let Some(mut part) = registry.lookup(canonical).cloned()
        {
            part.id = PartId(alias.to_string());
            registry.insert(part);
        }
    }
}

/// A non-fatal condition observed while loading a tiered registry
/// (Phase 15, R15.1).
#[derive(Debug, Clone)]
pub enum LoadWarning {
    /// A user (Tier-2) part shadows a shipped (Tier-1) part of the same
    /// `id`. The user entry wins, but the divergence is always reported
    /// so it stays visible. Maps to diagnostic code `W-SYNTH-REG-001`.
    Shadow { id: String, user_path: PathBuf },
    /// A stale Tier-2 revision was ignored; the shipped part remains active.
    StaleOverlay {
        id: String,
        overlay_revision: u32,
        shipped_revision: u32,
        user_path: PathBuf,
    },
}

/// Outcome of [`load_tiered`]: the merged registry plus any warnings
/// (e.g. shadowed parts) that should be surfaced to the user.
#[derive(Debug)]
pub struct LoadResult {
    pub registry: Registry,
    pub warnings: Vec<LoadWarning>,
}

/// Resolve the Tier-2 (per-user) registry directory (Phase 15, R15.1).
///
/// Honours `SYNTH_USER_REGISTRY_DIR` (explicit override), then the XDG
/// base directory spec (`$XDG_DATA_HOME/synth/registry/parts`, falling
/// back to `~/.local/share/synth/registry/parts` on Linux). Returns
/// `None` when no base directory can be determined (e.g. no `HOME` on a
/// non-XDG platform).
pub fn user_registry_dir() -> Option<PathBuf> {
    registry_dir(&env_var, "SYNTH_USER_REGISTRY_DIR", "parts")
}

/// Resolve the *installed* Tier-1 (shipped) registry directory — the
/// XDG location `synth registry install` materializes the embedded
/// seed into. Honours `SYNTH_SHIPPED_REGISTRY_DIR` (explicit
/// override), then the XDG base directory spec
/// (`$XDG_DATA_HOME/synth/registry/shipped`, falling back to
/// `~/.local/share/synth/registry/shipped` on Linux). Distinct from
/// the Tier-2 [`user_registry_dir`] path so the two tiers never
/// alias each other. Returns `None` when no base directory can be
/// determined.
#[must_use]
pub fn shipped_registry_dir() -> Option<PathBuf> {
    registry_dir(&env_var, "SYNTH_SHIPPED_REGISTRY_DIR", "shipped")
}

/// A non-empty environment variable.
fn env_var(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The registry directory for one tier: `override_key` if set, else
/// `$XDG_DATA_HOME/synth/registry/<leaf>`, else
/// `$HOME/.local/share/synth/registry/<leaf>`. `lookup` answers like
/// [`std::env::var`]; an empty value counts as unset.
fn registry_dir(
    lookup: &dyn Fn(&str) -> Option<String>,
    override_key: &str,
    leaf: &str,
) -> Option<PathBuf> {
    let get = |key: &str| lookup(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(dir) = get(override_key) {
        return Some(dir);
    }
    let data = get("XDG_DATA_HOME")
        .or_else(|| get("HOME").map(|home| home.join(".local").join("share")))?;
    Some(data.join("synth").join("registry").join(leaf))
}

/// Materialize the embedded seed registry into `target` (creating
/// parent directories). Tier-1 semantics: shipped files are
/// overwritten in place — the binary's copy is authoritative — while
/// files the user added alongside survive untouched (those belong in
/// the Tier-2 overlay). Returns the number of files written.
///
/// # Errors
/// Propagates filesystem errors from creating directories or
/// writing files.
pub fn write_embedded_seed(target: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(target)?;
    for (rel, contents) in seed_embed::SEED_FILES {
        let dest = target.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&dest, contents)?;
    }
    Ok(seed_embed::SEED_FILES.len())
}

/// Load a two-tier registry (Phase 15, R15.1): Tier 1 (shipped, read-only)
/// followed by Tier 2 (per-user). All existing per-file validation runs
/// identically on both tiers. An `id` collision resolves to the **user**
/// entry shadowing the shipped one; the divergence is recorded as a
/// [`LoadWarning::Shadow`] (`W-SYNTH-REG-001`) and stale overlay warnings
/// instead of failing, so local extensions stay usable while divergence is
/// visible. Stale overlays are ignored and leave the shipped part active.
///
/// Pass `strict = true` to promote shadowing into a hard error (CI /
/// production exports via `--strict-registry`).
pub fn load_tiered(
    global_dir: &Path,
    user_dir: &Path,
    strict: bool,
) -> Result<LoadResult, LoadError> {
    let mut warnings = Vec::new();
    let mut registry = load_dir(global_dir)?;

    // Remember shipped `id`s so we can flag user shadowing.
    let shipped_ids: std::collections::HashSet<String> =
        registry.ids().map(|id| id.as_str().to_string()).collect();
    let shipped_versions: std::collections::HashMap<String, u32> = registry
        .iter()
        .map(|(id, part)| (id.as_str().to_string(), part.version))
        .collect();

    if user_dir.exists() {
        // Track user-internal `id`s to surface intra-tier collisions.
        let mut seen_user: std::collections::HashSet<String> = std::collections::HashSet::new();
        for user_path in collect_paths(user_dir)? {
            let (path, bytes) = read_source(&user_path)?;
            let part: Part = toml::from_str(&bytes).map_err(|source| LoadError::Parse {
                path: path.clone(),
                source,
            })?;
            validate_part(&path, &part)?;

            let is_shadow = shipped_ids.contains(part.id.as_str());
            if let Some(&shipped_revision) = shipped_versions.get(part.id.as_str())
                && part.version < shipped_revision
            {
                if strict {
                    return Err(LoadError::StaleOverlay {
                        id: part.id.as_str().to_string(),
                        overlay_revision: part.version,
                        shipped_revision,
                        path: user_path,
                    });
                }
                warnings.push(LoadWarning::StaleOverlay {
                    id: part.id.as_str().to_string(),
                    overlay_revision: part.version,
                    shipped_revision,
                    user_path,
                });
                continue;
            }
            let dupe_user = !seen_user.insert(part.id.as_str().to_string());
            if is_shadow {
                if strict {
                    return Err(LoadError::DuplicatePartId {
                        id: part.id.as_str().to_string(),
                        path: path.clone(),
                    });
                }
                warnings.push(LoadWarning::Shadow {
                    id: part.id.as_str().to_string(),
                    user_path: path.clone(),
                });
            }
            if dupe_user {
                warnings.push(LoadWarning::Shadow {
                    id: part.id.as_str().to_string(),
                    user_path: path.clone(),
                });
            }
            registry.insert(part);
        }
    }

    Ok(LoadResult { registry, warnings })
}

/// Merge the Tier-2 (per-user) registry directory on top of an
/// already-loaded global [`Registry`] — the in-memory twin of
/// [`load_tiered`]'s user-overlay stage. Shadowing semantics are
/// identical: user entries win, `strict` promotes a shadow to a hard
/// error.
pub fn load_user_overlay(
    global: Registry,
    user_dir: &Path,
    strict: bool,
) -> Result<LoadResult, LoadError> {
    let shipped_ids: std::collections::HashSet<String> =
        global.ids().map(|id| id.as_str().to_string()).collect();
    let shipped_versions: std::collections::HashMap<String, u32> = global
        .iter()
        .map(|(id, part)| (id.as_str().to_string(), part.version))
        .collect();
    let mut registry = global;
    let mut warnings = Vec::new();
    let mut seen_user: std::collections::HashSet<String> = std::collections::HashSet::new();

    if user_dir.exists() {
        for user_path in collect_paths(user_dir)? {
            let (path, bytes) = read_source(&user_path)?;
            let part: Part = toml::from_str(&bytes).map_err(|source| LoadError::Parse {
                path: path.clone(),
                source,
            })?;
            validate_part(&path, &part)?;

            let is_shadow = shipped_ids.contains(part.id.as_str());
            if let Some(&shipped_revision) = shipped_versions.get(part.id.as_str())
                && part.version < shipped_revision
            {
                if strict {
                    return Err(LoadError::StaleOverlay {
                        id: part.id.as_str().to_string(),
                        overlay_revision: part.version,
                        shipped_revision,
                        path: user_path,
                    });
                }
                warnings.push(LoadWarning::StaleOverlay {
                    id: part.id.as_str().to_string(),
                    overlay_revision: part.version,
                    shipped_revision,
                    user_path,
                });
                continue;
            }
            let dupe_user = !seen_user.insert(part.id.as_str().to_string());
            if is_shadow || dupe_user {
                if strict && is_shadow {
                    return Err(LoadError::DuplicatePartId {
                        id: part.id.as_str().to_string(),
                        path: path.clone(),
                    });
                }
                warnings.push(LoadWarning::Shadow {
                    id: part.id.as_str().to_string(),
                    user_path: path.clone(),
                });
            }
            registry.insert(part);
        }
    }

    Ok(LoadResult { registry, warnings })
}

/// Generate a minimal, valid `.synth.toml` skeleton for a part that is
/// not yet in the registry (Phase 15, R15.6). Every generated pin is
/// `required = false` so the design can be validated and exported while
/// the agent/user fills in real electrical types and capabilities from a
/// datasheet. The skeleton carries `[provenance] source = "authored"`
/// with an empty `reviewed_by`, so it is flagged `W-SYNTH-PART-UNVERIFIED`
/// until reviewed.
///
/// The returned string always parses via [`load_from_strs`].
pub fn create_part_stub(id: &str, pins: &[String]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = writeln!(out, "id = {}", toml_string(id));
    out.push_str("kind = \"ic\"\n");
    out.push_str("version = 1\n\n");
    out.push_str("[provenance]\n");
    out.push_str("source = \"authored\"\n");
    out.push_str("reviewed_by = \"\"\n\n");
    for (i, name) in pins.iter().enumerate() {
        out.push_str("[[pins]]\n");
        let _ = writeln!(out, "name = {}", toml_string(name));
        let _ = writeln!(out, "number = \"{}\"", i + 1);
        out.push_str("electrical_type = \"bidirectional\"\n");
        out.push_str("required = false\n\n");
    }
    out
}

/// Minimal TOML basic-string escaping (double quote + backslash).
fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), LoadError> {
    let entries = std::fs::read_dir(dir).map_err(|source| LoadError::ReadDir {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| LoadError::ReadDir {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out)?;
        } else if path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.ends_with(".synth.toml"))
        {
            out.push(path);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn validate_part(path: &Path, part: &Part) -> Result<(), LoadError> {
    // id must match filename stem (without the `.synth.toml` suffix).
    let expected_id = path
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".synth.toml"))
        .unwrap_or("");
    if part.id.as_str() != expected_id {
        return Err(LoadError::IdMismatch {
            path: path.to_path_buf(),
            found: part.id.as_str().to_string(),
            expected: expected_id.to_string(),
        });
    }

    if let Some(provenance) = part.provenance.as_ref()
        && let Some(license) = provenance.license.as_deref()
        && (license.trim().is_empty()
            || license
                .chars()
                .any(|ch| !(ch.is_ascii_alphanumeric() || "-._:+() ".contains(ch))))
    {
        return Err(LoadError::InvalidPlatformMetadata {
            path: path.to_path_buf(),
            message: "license must be a non-empty SPDX-style identifier or expression".into(),
        });
    }
    if let Some(provenance) = part.provenance.as_ref() {
        for reference in &provenance.references {
            if reference.purpose.trim().is_empty()
                || reference.url.trim().is_empty()
                || reference.revision.trim().is_empty()
                || reference.license.trim().is_empty()
                || reference
                    .license
                    .chars()
                    .any(|ch| !(ch.is_ascii_alphanumeric() || "-._:+() ".contains(ch)))
            {
                return Err(LoadError::InvalidPlatformMetadata {
                    path: path.to_path_buf(),
                    message: "each provenance reference needs purpose, URL, revision and a license identifier".into(),
                });
            }
        }
    }
    if let Some(platform) = part
        .provenance
        .as_ref()
        .and_then(|provenance| provenance.platform.as_ref())
    {
        if platform.roles.is_empty()
            || platform.families.is_empty()
            || platform
                .families
                .iter()
                .any(|family| family.trim().is_empty())
        {
            return Err(LoadError::InvalidPlatformMetadata {
                path: path.to_path_buf(),
                message: "platform profiles need at least one role and one named family".into(),
            });
        }
        if platform
            .contact_count
            .is_some_and(|expected| usize::from(expected) != part.pins.len())
        {
            return Err(LoadError::InvalidPlatformMetadata {
                path: path.to_path_buf(),
                message: format!(
                    "declared package contact count does not match the {} pin-to-pad entries",
                    part.pins.len()
                ),
            });
        }
        if platform
            .contact_current_max_ma
            .is_some_and(|value| !value.is_finite() || value <= 0.0)
            || platform
                .contact_voltage_max_v
                .is_some_and(|value| !value.is_finite() || value <= 0.0)
            || platform
                .pitch_mm
                .is_some_and(|value| !value.is_finite() || value <= 0.0)
        {
            return Err(LoadError::InvalidPlatformMetadata {
                path: path.to_path_buf(),
                message: "contact ratings must be finite positive values".into(),
            });
        }
        if platform.mating_keepout.as_ref().is_some_and(|keepout| {
            [
                keepout.width_mm,
                keepout.height_mm,
                keepout.offset_x_mm,
                keepout.offset_y_mm,
            ]
            .iter()
            .any(|value| !value.is_finite())
                || keepout.width_mm <= 0.0
                || keepout.height_mm <= 0.0
        }) {
            return Err(LoadError::InvalidPlatformMetadata {
                path: path.to_path_buf(),
                message:
                    "mating keepout dimensions and offsets must be finite and dimensions positive"
                        .into(),
            });
        }
        let mut interface_names = HashSet::new();
        for interface in &platform.interfaces {
            if interface.name.trim().is_empty()
                || interface.family.trim().is_empty()
                || !interface_names.insert(interface.name.to_ascii_lowercase())
                || interface.lanes == Some(0)
                || interface
                    .pins
                    .iter()
                    .any(|name| !part.pins.iter().any(|pin| pin.name == *name))
                || interface.signals.iter().any(|signal| {
                    signal.signal.trim().is_empty()
                        || !part.pins.iter().any(|pin| pin.name == signal.pin)
                })
            {
                return Err(LoadError::InvalidPlatformMetadata {
                    path: path.to_path_buf(),
                    message: format!(
                        "interface `{}` has a duplicate/empty name, invalid lane count, or pin not present in the part map",
                        interface.name
                    ),
                });
            }
        }
    }

    let mut seen_names = HashSet::new();
    let mut seen_numbers = HashSet::new();
    for pin in &part.pins {
        if !seen_names.insert(&pin.name) {
            return Err(LoadError::DuplicatePinName {
                path: path.to_path_buf(),
                name: pin.name.clone(),
            });
        }
        if !seen_numbers.insert(&pin.number.0) {
            return Err(LoadError::DuplicatePinNumber {
                path: path.to_path_buf(),
                number: pin.number.0.clone(),
            });
        }
        for &cap in &pin.capabilities {
            if let Some(required) = cap.required_electrical_type()
                && pin.electrical_type != required
            {
                return Err(LoadError::CapabilityElectricalMismatch {
                    path: path.to_path_buf(),
                    pin: pin.name.clone(),
                    capability: cap,
                    required,
                    actual: pin.electrical_type,
                });
            }
        }
        if let Some(drive) = &pin.drive {
            validate_pin_drive(path, &pin.name, pin.electrical_type, drive)?;
        }
        if let Some(pwm) = &pin.pwm {
            validate_pin_pwm(path, &pin.name, pin.electrical_type, pwm)?;
        }
        if let Some(gate) = &pin.gate {
            validate_pin_gate(path, &pin.name, gate)?;
        }
    }

    // Pin-number invariant: if the part references a KiCad stock
    // symbol, every registry pin number must exist in that symbol.
    // Skipped when KiCad isn't installed locally (CI without KiCad);
    // the schematic exporter then falls back to a synthesized
    // rectangle and there's no real symbol to disagree with.
    if let Some(lib_id) = part.kicad_symbol.as_deref()
        && let Some(facts) = crate::kicad_pin_check::pin_facts(lib_id)
        && let Some(kicad_numbers) = facts.numbers.as_ref()
    {
        for pin in &part.pins {
            if pin.footprint_only {
                if kicad_numbers.contains(&pin.number.0) {
                    return Err(LoadError::KicadPinMismatch {
                        path: path.to_path_buf(),
                        kicad_symbol: lib_id.to_string(),
                        registry_pin: pin.name.clone(),
                        registry_number: pin.number.0.clone(),
                    });
                }
                continue;
            }
            if !kicad_numbers.contains(&pin.number.0) {
                return Err(LoadError::KicadPinMismatch {
                    path: path.to_path_buf(),
                    kicad_symbol: lib_id.to_string(),
                    registry_pin: pin.name.clone(),
                    registry_number: pin.number.0.clone(),
                });
            }
        }
    }

    check_kicad_pin_roles(part, path)?;

    if let Some(ref dims) = part.footprint_dimensions
        && (dims.width_mm <= 0.0 || dims.height_mm <= 0.0)
    {
        return Err(LoadError::InvalidFootprintDimensions {
            path: path.to_path_buf(),
            message: format!(
                "width_mm ({}) and height_mm ({}) must be positive",
                dims.width_mm, dims.height_mm
            ),
        });
    }

    if let Some(ref dims) = part.footprint_dimensions {
        // TOML accepts `nan` and `inf`; neither is a position, and NaN would
        // compare false against every bound and pass every check below.
        let not_finite = dims
            .mating_plane_offset_mm
            .into_iter()
            .chain(dims.mating_overhang_mm.into_iter().flatten())
            .chain(dims.mating_seat_mm)
            .find(|v| !v.is_finite());
        if let Some(value) = not_finite {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message: format!(
                    "mating_plane_offset_mm, mating_overhang_mm and mating_seat_mm must be finite, found {value}"
                ),
            });
        }
        if dims.antenna_face.is_some() != dims.antenna_plane_offset_mm.is_some()
            || dims
                .antenna_plane_offset_mm
                .is_some_and(|mm| !mm.is_finite())
        {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message: "antenna_face and antenna_plane_offset_mm go together: the offset places the antenna end along the face, and must be finite"
                    .to_string(),
            });
        }
        // A coin cell goes in from above, anywhere on the board. With a mating
        // face the holder is judged, and placed, as a socket on a board edge.
        if dims.mating_face.is_some()
            && part
                .kicad_footprint
                .as_deref()
                .is_some_and(|footprint| footprint.starts_with("Battery:BatteryHolder_"))
        {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message: "a battery holder has no mating_face: nothing plugs into it from an edge"
                    .to_string(),
            });
        }
        if dims.edge_mount && dims.mating_face.is_none() {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message:
                    "edge_mount needs mating_face: the face is what must point out of the edge"
                        .to_string(),
            });
        }
        if dims.mating_plane_offset_mm.is_some() && dims.mating_face.is_none() {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message:
                    "mating_plane_offset_mm needs mating_face: the offset is measured along it"
                        .to_string(),
            });
        }
        if let Some([lo, hi]) = dims.mating_overhang_mm
            && (lo > hi || dims.mating_plane_offset_mm.is_none())
        {
            return Err(LoadError::InvalidFootprintDimensions {
                path: path.to_path_buf(),
                message: format!(
                    "mating_overhang_mm [{lo}, {hi}] needs min <= max and a mating_plane_offset_mm"
                ),
            });
        }
        if let Some(seat) = dims.mating_seat_mm {
            let [lo, hi] = dims.mating_overhang_mm.unwrap_or([0.0, 0.0]);
            if dims.mating_plane_offset_mm.is_none() || !(lo..=hi).contains(&seat) {
                return Err(LoadError::InvalidFootprintDimensions {
                    path: path.to_path_buf(),
                    message: format!(
                        "mating_seat_mm {seat} needs a mating_plane_offset_mm and must be inside mating_overhang_mm [{lo}, {hi}]"
                    ),
                });
            }
        }
    }

    for rule in &part.required_decoupling {
        for pin in std::iter::once(&rule.net).chain(rule.to.as_ref()) {
            if part.find_pin(pin).is_none() {
                return Err(LoadError::UnknownDecouplingPin {
                    path: path.to_path_buf(),
                    pin: pin.clone(),
                });
            }
        }
    }

    if let Some(ref op) = part.operating_conditions
        && let (Some(min), Some(max)) = (op.min_voltage_v, op.max_voltage_v)
        && min > max
    {
        return Err(LoadError::InvalidOperatingConditions {
            path: path.to_path_buf(),
            min,
            max,
        });
    }

    if let Some(ref op) = part.operating_conditions
        && let (Some(min), Some(max)) = (op.ambient_min_c, op.ambient_max_c)
        && min > max
    {
        return Err(LoadError::InvalidAmbientRange {
            path: path.to_path_buf(),
            min,
            max,
        });
    }

    if let Some(pct) = part
        .operating_conditions
        .as_ref()
        .and_then(|op| op.value_tolerance_pct)
        && !(pct > 0.0 && pct < 100.0)
    {
        return Err(LoadError::InvalidValueTolerance {
            path: path.to_path_buf(),
            pct,
        });
    }

    if let Some(ref spice) = part.spice {
        validate_spice_model(path, spice)?;
    }

    let _ = PartId(part.id.as_str().to_string());
    Ok(())
}

/// Role invariant: a registry pin's declared role must not contradict the
/// KiCad symbol pin carrying the same number.
///
/// The pin-number check proves the pad exists; it cannot tell whether it is
/// the right pad, because a part that numbers its pins 1, 2, 3 in the order
/// the author listed the signals hits numbers every package has. Five shipped
/// parts did exactly that, putting a 3.3 V rail on an Ethernet transmit pad
/// and a reset line on a supply pin. Comparing roles catches that class
/// without needing to know the part.
///
/// Skipped, like the number check, when no symbol library resolves.
fn check_kicad_pin_roles(part: &Part, path: &Path) -> Result<(), LoadError> {
    let Some(lib_id) = part.kicad_symbol.as_deref() else {
        return Ok(());
    };
    let Some(facts) = crate::kicad_pin_check::pin_facts(lib_id) else {
        return Ok(());
    };
    let Some(kicad_types) = facts.types.as_ref() else {
        return Ok(());
    };
    let names = facts.names.as_ref();
    for pin in &part.pins {
        let Some(symbol_types) = kicad_types.get(&pin.number.0) else {
            continue;
        };
        if crate::kicad_pin_check::roles_agree(pin.electrical_type, symbol_types) {
            continue;
        }
        let carries = names.and_then(|n| n.get(&pin.number.0)).map_or_else(
            || "an unnamed pin".to_string(),
            |n| n.iter().cloned().collect::<Vec<_>>().join("/"),
        );
        let types = symbol_types.iter().cloned().collect::<Vec<_>>().join("/");
        return Err(LoadError::KicadPinRoleMismatch {
            path: path.to_path_buf(),
            kicad_symbol: lib_id.to_string(),
            registry_number: pin.number.0.clone(),
            detail: format!(
                "the part declares `{}` as {:?}, the symbol carries {} there ({})",
                pin.name, pin.electrical_type, types, carries
            ),
        });
    }
    Ok(())
}

/// A drive block is datasheet data: every number must be usable, and the
/// reference it came from must be recorded.
fn validate_pin_drive(
    path: &Path,
    pin: &str,
    electrical_type: crate::ElectricalType,
    drive: &crate::part::PinDrive,
) -> Result<(), LoadError> {
    let invalid = |message: String| LoadError::InvalidPinDrive {
        path: path.to_path_buf(),
        pin: pin.to_string(),
        message,
    };
    if !electrical_type.can_output() {
        return Err(invalid(format!(
            "`[pins.drive]` requires an output-capable electrical type, not `{electrical_type:?}`"
        )));
    }
    if drive
        .datasheet_ref
        .as_deref()
        .is_none_or(|reference| reference.trim().is_empty())
    {
        return Err(invalid(
            "`datasheet_ref` is required; record the datasheet page or table".to_string(),
        ));
    }
    for (label, value) in [
        ("high_v", drive.high_v),
        ("low_v", drive.low_v),
        ("max_source_ma", drive.max_source_ma),
        ("max_sink_ma", drive.max_sink_ma),
    ] {
        if !value.is_finite() {
            return Err(invalid(format!("`{label}` must be finite")));
        }
    }
    if drive.high_v < 0.0 {
        return Err(invalid("`high_v` must not be negative".to_string()));
    }
    if drive.low_v < 0.0 {
        return Err(invalid("`low_v` must not be negative".to_string()));
    }
    if drive.high_v <= drive.low_v {
        return Err(invalid(format!(
            "`high_v` ({}) must be greater than `low_v` ({})",
            drive.high_v, drive.low_v
        )));
    }
    for (label, value) in [
        ("max_source_ma", drive.max_source_ma),
        ("max_sink_ma", drive.max_sink_ma),
    ] {
        if value <= 0.0 {
            return Err(invalid(format!("`{label}` must be greater than 0")));
        }
    }
    if let Some(resistance) = drive.output_resistance_ohm
        && (!resistance.is_finite() || resistance <= 0.0)
    {
        return Err(invalid(
            "`output_resistance_ohm` must be a positive finite number".to_string(),
        ));
    }
    Ok(())
}

/// PWM data is datasheet data too: it belongs on an output-capable pin and
/// every value must be usable.
fn validate_pin_pwm(
    path: &Path,
    pin: &str,
    electrical_type: crate::ElectricalType,
    pwm: &crate::part::PinPwm,
) -> Result<(), LoadError> {
    let invalid = |message: String| LoadError::InvalidPinPwm {
        path: path.to_path_buf(),
        pin: pin.to_string(),
        message,
    };
    if !electrical_type.can_output() {
        return Err(invalid(format!(
            "`[pins.pwm]` requires an output-capable electrical type, not `{electrical_type:?}`"
        )));
    }
    if !pwm.pwm_max_hz.is_finite() || pwm.pwm_max_hz <= 0.0 {
        return Err(invalid(
            "`pwm_max_hz` must be a positive finite number".to_string(),
        ));
    }
    if pwm.datasheet_ref.trim().is_empty() {
        return Err(invalid(
            "`datasheet_ref` is required; record the datasheet page or table".to_string(),
        ));
    }
    Ok(())
}

/// Gate data is datasheet data: the capacitance must be usable and its
/// source recorded.
fn validate_pin_gate(path: &Path, pin: &str, gate: &crate::part::PinGate) -> Result<(), LoadError> {
    let invalid = |message: String| LoadError::InvalidPinGate {
        path: path.to_path_buf(),
        pin: pin.to_string(),
        message,
    };
    if !gate.input_capacitance_pf.is_finite() || gate.input_capacitance_pf <= 0.0 {
        return Err(invalid(
            "`input_capacitance_pf` must be a positive finite number".to_string(),
        ));
    }
    if gate.datasheet_ref.trim().is_empty() {
        return Err(invalid(
            "`datasheet_ref` is required; record the datasheet page or table".to_string(),
        ));
    }
    Ok(())
}

/// Shape checks only: whether the model file exists or defines the subcircuit
/// is checked when a simulation runs, so `validate` and `export` never fail on
/// a missing model.
fn validate_spice_model(path: &Path, spice: &crate::part::SpiceModel) -> Result<(), LoadError> {
    let invalid = |message: String| LoadError::InvalidSpiceModel {
        path: path.to_path_buf(),
        message,
    };
    if spice.file.trim().is_empty() {
        return Err(invalid("`file` is empty".to_string()));
    }
    if spice.subckt.trim().is_empty() {
        return Err(invalid("`subckt` is empty".to_string()));
    }
    if spice.pin_order.is_empty() {
        return Err(invalid("`pin_order` is empty".to_string()));
    }
    let mut seen = HashSet::new();
    for pin in &spice.pin_order {
        if pin.trim().is_empty() {
            return Err(invalid(
                "`pin_order` contains an empty pin name".to_string(),
            ));
        }
        if !seen.insert(pin) {
            return Err(invalid(format!("`pin_order` lists pin `{pin}` twice")));
        }
    }
    for (name, value) in &spice.params {
        if name.is_empty() {
            return Err(invalid("`params` contains an empty name".to_string()));
        }
        let mut chars = name.chars();
        let valid_start = chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
        if !valid_start || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(invalid(format!(
                "parameter name `{name}` must match `[A-Za-z_][A-Za-z0-9_]*`"
            )));
        }
        if value.trim().is_empty() {
            return Err(invalid(format!("parameter `{name}` has an empty value")));
        }
        if value.chars().any(char::is_whitespace) {
            return Err(invalid(format!(
                "parameter `{name}` value `{value}` must not contain whitespace"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::env;

    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .canonicalize()
            .unwrap()
    }

    #[test]
    fn seed_registry_loads() {
        let dir = workspace_root().join("registry").join("parts");
        let registry = load_dir(&dir).expect("seed registry must load");
        assert!(!registry.is_empty(), "expected at least one seed part");
        assert!(
            registry.lookup("rp2350").is_some(),
            "rp2350 should be in the seed registry"
        );
    }

    #[test]
    fn kicad_pin_mismatch_is_caught_at_load() {
        // Synthetic part that claims pin number `99` while
        // referencing `Device:R` (which has pins 1 and 2). Only
        // exercised when KiCad's bundled symbol library is
        // available locally — silently skipped on CI without
        // KiCad (the underlying verifier returns None).
        if crate::kicad_pin_check::kicad_pin_numbers("Device:R").is_none() {
            eprintln!("skipping pin-mismatch test: KiCad symbol library not present");
            return;
        }
        let toml = r#"
id = "bogus_resistor"
kind = "resistor"
kicad_symbol = "Device:R"
[[pins]]
name = "p1"
number = "99"
electrical_type = "passive"
"#;
        let err = load_from_strs(&[("bogus_resistor.synth.toml", toml)])
            .expect_err("pin 99 should not match Device:R");
        match err {
            LoadError::KicadPinMismatch {
                registry_number, ..
            } => assert_eq!(registry_number, "99"),
            other => panic!("expected KicadPinMismatch, got {other:?}"),
        }
    }

    #[test]
    fn a_footprint_only_pad_may_be_absent_from_the_symbol() {
        // The exposed-pad case. `Device:R` has pins 1 and 2; pad 3 exists on
        // no symbol, which is exactly the situation a thermal pad is in.
        // Declared `footprint_only`, it loads; the pin beside it proves the
        // flag is doing the work rather than the check having been dropped.
        if crate::kicad_pin_check::kicad_pin_numbers("Device:R").is_none() {
            eprintln!("skipping footprint-only test: KiCad symbol library not present");
            return;
        }
        let toml = r#"
id = "padded_resistor"
kind = "resistor"
kicad_symbol = "Device:R"
[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"
[[pins]]
name = "ep"
number = "3"
electrical_type = "passive"
footprint_only = true
"#;
        let registry = load_from_strs(&[("padded_resistor.synth.toml", toml)])
            .expect("a footprint-only pad must not be checked against the symbol");
        let part = registry.lookup("padded_resistor").expect("part");
        let ep = part.find_pin("ep").expect("ep pin");
        assert!(ep.footprint_only, "the flag must survive the load");
        assert_eq!(ep.number.0, "3");
    }

    #[test]
    fn a_footprint_only_pin_must_not_exist_on_the_symbol() {
        // The inverse of the exposed-pad case: when the flag is set on a
        // number the symbol actually carries, the loader must reject it,
        // otherwise a real symbol pin could be marked footprint-only and
        // bypass pin validation.
        if crate::kicad_pin_check::kicad_pin_numbers("Device:R").is_none() {
            eprintln!("skipping footprint-only guard test: KiCad symbol library not present");
            return;
        }
        // use a number present on the symbol (2), not a duplicate
        let toml = r#"
id = "bogus_footprint_only"
kind = "resistor"
kicad_symbol = "Device:R"
[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"
[[pins]]
name = "ep"
number = "2"
electrical_type = "passive"
footprint_only = true
"#;
        let err = load_from_strs(&[("bogus_footprint_only.synth.toml", toml)])
            .expect_err("pad 2 is on the symbol and must not be footprint-only");
        match err {
            LoadError::KicadPinMismatch {
                registry_number, ..
            } => assert_eq!(registry_number, "2"),
            other => panic!("expected KicadPinMismatch, got {other:?}"),
        }
    }

    #[test]
    fn a_pad_that_is_not_footprint_only_is_still_checked() {
        // The same part without the flag must still be rejected, or the
        // mechanism would be a way to silence the check rather than to
        // describe a pad.
        if crate::kicad_pin_check::kicad_pin_numbers("Device:R").is_none() {
            eprintln!("skipping footprint-only control: KiCad symbol library not present");
            return;
        }
        let toml = r#"
id = "padded_resistor"
kind = "resistor"
kicad_symbol = "Device:R"
[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"
[[pins]]
name = "ep"
number = "3"
electrical_type = "passive"
"#;
        let err = load_from_strs(&[("padded_resistor.synth.toml", toml)])
            .expect_err("pad 3 is on no symbol and claims to be a symbol pin");
        match err {
            LoadError::KicadPinMismatch {
                registry_number, ..
            } => assert_eq!(registry_number, "3"),
            other => panic!("expected KicadPinMismatch, got {other:?}"),
        }
    }

    #[test]
    #[allow(clippy::similar_names)] // `usb_dp` and `usb_dn` are the actual pin names
    fn rp2350_has_usb_pins_with_correct_electrical_types() {
        let dir = workspace_root().join("registry").join("parts");
        let registry = load_dir(&dir).expect("seed registry must load");
        let rp2350 = registry.lookup("rp2350").expect("rp2350");

        let usb_dp = rp2350.find_pin("usb_dp").expect("usb_dp pin");
        assert_eq!(
            usb_dp.electrical_type,
            crate::ElectricalType::DifferentialPositive
        );
        assert!(usb_dp.capabilities.contains(&PinCapability::UsbDp));

        let usb_dn = rp2350.find_pin("usb_dn").expect("usb_dn pin");
        assert_eq!(
            usb_dn.electrical_type,
            crate::ElectricalType::DifferentialNegative
        );
        assert!(usb_dn.capabilities.contains(&PinCapability::UsbDn));
    }

    #[test]
    fn rtd_front_end_parts_match_their_datasheet_pinouts() {
        use crate::ElectricalType::{
            Analog, Clock, DoNotConnect, GroundReference, Input, Output, PowerInput, PowerOutput,
        };
        let dir = workspace_root().join("registry").join("parts");
        let registry = load_dir(&dir).expect("seed registry must load");

        // TI SBAS660C table 6 (RHB, 32-pin VQFN) and SBOS410I table 6 (D, 8-pin SOIC).
        let ads = registry.lookup("ads124s08").expect("ads124s08");
        let ref5025 = registry.lookup("ref5025").expect("ref5025");
        for part in [ads, ref5025] {
            assert!(
                !part.is_unverified(),
                "{} must be datasheet-verified",
                part.id
            );
            assert!(
                part.kicad_footprint.is_some(),
                "{} needs a footprint",
                part.id
            );
        }
        assert_eq!(ads.pins.len(), 33, "32 pins plus the thermal pad");
        for (name, number, ty) in [
            ("aincom", "1", Analog),
            ("ain0", "7", Analog),
            ("cs_n", "9", Input),
            ("dout_drdy", "12", Output),
            ("clk", "17", Clock),
            ("dgnd", "14", GroundReference),
            ("dvdd", "16", PowerInput),
            ("refout", "23", Analog),
            ("nc", "25", DoNotConnect),
            ("avdd", "26", PowerInput),
            ("avss", "27", GroundReference),
            ("refp1_ain6", "32", Analog),
            ("ep", "33", GroundReference),
        ] {
            let pin = ads
                .find_pin(name)
                .unwrap_or_else(|| panic!("ads124s08 {name}"));
            assert_eq!(
                (pin.number.0.as_str(), pin.electrical_type),
                (number, ty),
                "{name}"
            );
        }
        assert_eq!(ref5025.pins.len(), 8);
        for (name, number, ty) in [
            ("vin", "2", PowerInput),
            ("temp", "3", Analog),
            ("gnd", "4", GroundReference),
            ("vout", "6", PowerOutput),
            ("nc", "7", DoNotConnect),
        ] {
            let pin = ref5025
                .find_pin(name)
                .unwrap_or_else(|| panic!("ref5025 {name}"));
            assert_eq!(
                (pin.number.0.as_str(), pin.electrical_type),
                (number, ty),
                "{name}"
            );
        }
    }

    #[test]
    fn ble_node_parts_match_their_datasheet_pinouts() {
        use crate::ElectricalType::{Bidirectional, Input, Passive, PowerInput, PowerOutput};
        let dir = workspace_root().join("registry").join("parts");
        let registry = load_dir(&dir).expect("seed registry must load");

        // Bosch BST-BME280-DS002 table 35 (LGA-8), TI SNVS798Q table 4-2 (SOT-23),
        // Abracon ABM11W bottom view (pads 2 and 4 GND).
        let bme = registry.lookup("bme280").expect("bme280");
        let ldo = registry.lookup("lp5907_3v3").expect("lp5907_3v3");
        let xtal = registry.lookup("xtal_32mhz_nrf").expect("xtal_32mhz_nrf");
        for part in [bme, ldo, xtal] {
            assert!(
                !part.is_unverified(),
                "{} must be datasheet-verified",
                part.id
            );
            assert!(
                part.kicad_footprint.is_some(),
                "{} needs a footprint",
                part.id
            );
            assert!(
                part.provenance
                    .as_ref()
                    .and_then(|p| p.datasheet_url.as_ref())
                    .is_some(),
                "{} needs a datasheet url",
                part.id
            );
        }
        for (part, expected) in [
            (
                bme,
                vec![
                    ("gnd_1", "1", PowerInput),
                    ("csb", "2", Input),
                    ("sda", "3", Bidirectional),
                    ("scl", "4", Input),
                    ("sdo", "5", Input),
                    ("vddio", "6", PowerInput),
                    ("gnd_7", "7", PowerInput),
                    ("vdd", "8", PowerInput),
                ],
            ),
            (
                ldo,
                vec![
                    ("vin", "1", PowerInput),
                    ("gnd", "2", PowerInput),
                    ("en", "3", Input),
                    ("vout", "5", PowerOutput),
                ],
            ),
            (
                xtal,
                vec![
                    ("xtal_a", "1", Passive),
                    ("gnd_2", "2", Passive),
                    ("xtal_b", "3", Passive),
                    ("gnd_4", "4", Passive),
                ],
            ),
        ] {
            for (name, number, ty) in expected {
                let pin = part
                    .find_pin(name)
                    .unwrap_or_else(|| panic!("{} {name}", part.id));
                assert_eq!(
                    (pin.number.0.as_str(), pin.electrical_type),
                    (number, ty),
                    "{} {name}",
                    part.id
                );
            }
        }
        assert_eq!(bme.pins.len(), 8);
        assert!(
            bme.find_pin("sda")
                .unwrap()
                .capabilities
                .contains(&PinCapability::I2cSda)
        );
        assert!(
            bme.find_pin("scl")
                .unwrap()
                .capabilities
                .contains(&PinCapability::I2cScl)
        );
        // nRF52840 PS table 64 MHz crystal (HFXO): CL max 12 pF; Nordic BOM: CL 8 pF, C1 = C2 = 12 pF.
        assert!(
            ldo.operating_conditions.as_ref().unwrap().max_voltage_v >= Some(5.0),
            "LDO must take a USB 5 V input"
        );
        for pin in ["xtal_a", "xtal_b"] {
            let rule = xtal
                .required_decoupling
                .iter()
                .find(|r| r.net == pin)
                .unwrap_or_else(|| panic!("{pin} load capacitor"));
            assert_eq!((rule.value.as_str(), rule.count), ("12pf", 1), "{pin}");
        }
    }

    #[test]
    fn parses_footprint_dimensions_and_operating_conditions() {
        let toml = r#"
id = "test_ic"
kind = "ic"

[footprint_dimensions]
width_mm = 5.0
height_mm = 5.0
courtyard_margin_mm = 0.25

[operating_conditions]
min_voltage_v = 1.8
max_voltage_v = 3.6
max_current_ma = 100.0
forward_voltage_v = 2.0
forward_current_ma = 20.0

[[pins]]
name = "vcc"
number = "1"
electrical_type = "power_input"
voltage_max_v = 3.6

[[pins]]
name = "in"
number = "2"
electrical_type = "input"
unit = "A"
voltage_max_v = 5.0
"#;
        let reg = load_from_strs(&[("test_ic.synth.toml", toml)])
            .expect("valid part with dimensions & conditions");
        let part = reg.lookup("test_ic").unwrap();
        let dims = part.footprint_dimensions.as_ref().unwrap();
        assert_eq!(dims.width_mm, 5.0);
        assert_eq!(dims.height_mm, 5.0);
        assert_eq!(dims.courtyard_margin_mm, Some(0.25));

        let op = part.operating_conditions.as_ref().unwrap();
        assert_eq!(op.min_voltage_v, Some(1.8));
        assert_eq!(op.max_voltage_v, Some(3.6));
        assert_eq!(op.max_current_ma, Some(100.0));
        assert_eq!(op.forward_voltage_v, Some(2.0));
        assert_eq!(op.forward_current_ma, Some(20.0));

        let pin_in = part.find_pin("in").unwrap();
        assert_eq!(pin_in.unit.as_deref(), Some("A"));
        assert_eq!(pin_in.voltage_max_v, Some(5.0));
    }

    #[test]
    fn parses_label_hints_in_footprint_dimensions() {
        let toml = r#"
id = "test_header"
kind = "connector"

[footprint_dimensions]
width_mm = 3.5
height_mm = 8.6
label_side = "below"
label_hidden = true

[[pins]]
name = "p1"
number = "1"
electrical_type = "passive"
"#;
        let reg = load_from_strs(&[("test_header.synth.toml", toml)]).expect("valid part");
        let dims = reg
            .lookup("test_header")
            .unwrap()
            .footprint_dimensions
            .as_ref()
            .unwrap();
        assert_eq!(dims.label_side, Some(crate::part::LabelSide::Below));
        assert_eq!(dims.label_hidden, Some(true));
    }

    #[test]
    fn a_part_without_label_hints_has_none() {
        let toml = r#"
id = "plain"
kind = "resistor"

[footprint_dimensions]
width_mm = 2.0
height_mm = 1.0
"#;
        let reg = load_from_strs(&[("plain.synth.toml", toml)]).expect("valid part");
        let dims = reg
            .lookup("plain")
            .unwrap()
            .footprint_dimensions
            .as_ref()
            .unwrap();
        assert_eq!((dims.label_side, dims.label_hidden), (None, None));
    }

    #[test]
    fn an_unknown_label_side_is_rejected() {
        let toml = r#"
id = "bad_side"
kind = "resistor"

[footprint_dimensions]
width_mm = 2.0
height_mm = 1.0
label_side = "inside"
"#;
        assert!(load_from_strs(&[("bad_side.synth.toml", toml)]).is_err());
    }

    #[test]
    fn create_part_stub_is_valid_and_unverified() {
        let stub = create_part_stub("mystery_ic", &["vcc".into(), "gnd".into(), "sda".into()]);
        let reg = load_from_strs(&[("mystery_ic.synth.toml", &stub)])
            .expect("stub must parse and validate");
        let part = reg.lookup("mystery_ic").expect("stub part present");
        assert_eq!(part.pins.len(), 3, "stub should carry the supplied pins");
        assert!(!part.pins[0].required, "stub pins are not required");
        assert!(
            part.is_unverified(),
            "authored stub without reviewed_by is unverified"
        );
    }

    #[test]
    fn tiered_load_shadows_global_with_warning() {
        let tmp = std::env::temp_dir().join(format!("synth_tiered_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let global = tmp.join("global");
        let user = tmp.join("user");
        std::fs::create_dir_all(&global).unwrap();
        std::fs::create_dir_all(&user).unwrap();

        // Shipped part `rp2350`.
        std::fs::write(
            global.join("rp2350.synth.toml"),
            "id = \"rp2350\"\nkind = \"ic\"\n[[pins]]\nname = \"a\"\nnumber = \"1\"\nelectrical_type = \"input\"\n",
        )
        .unwrap();
        // User override of `rp2350` + a brand-new `local_led`.
        std::fs::write(
            user.join("rp2350.synth.toml"),
            "id = \"rp2350\"\nkind = \"ic\"\n[[pins]]\nname = \"b\"\nnumber = \"1\"\nelectrical_type = \"input\"\n",
        )
        .unwrap();
        std::fs::write(
            user.join("local_led.synth.toml"),
            "id = \"local_led\"\nkind = \"led\"\n[[pins]]\nname = \"k\"\nnumber = \"1\"\nelectrical_type = \"output\"\n",
        )
        .unwrap();

        let res = load_tiered(&global, &user, false).expect("tiered load succeeds");
        assert_eq!(res.warnings.len(), 1, "one shadow expected");
        match &res.warnings[0] {
            LoadWarning::Shadow { id, user_path } => {
                assert_eq!(id, "rp2350");
                assert_eq!(
                    user_path,
                    &user.join("rp2350.synth.toml"),
                    "the warning must name the user file that shadows the shipped part"
                );
            }
            LoadWarning::StaleOverlay { .. } => panic!("no stale overlay expected"),
        }
        // User entry wins: pin name should be the override's `b`.
        let rp = res.registry.lookup("rp2350").expect("rp2350 present");
        assert_eq!(rp.pins[0].name, "b");
        assert!(res.registry.lookup("local_led").is_some());

        // Strict mode promotes the shadow to a hard error.
        assert!(load_tiered(&global, &user, true).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn provenance_without_a_reviewer_is_unverified() {
        let verified = "id = \"v1\"\nkind = \"ic\"\n[[pins]]\nname = \"a\"\nnumber = \"1\"\nelectrical_type = \"input\"\n";
        let reg = load_from_strs(&[("v1.synth.toml", verified)]).unwrap();
        assert!(
            reg.lookup("v1").unwrap().is_unverified(),
            "no provenance = no reviewer = unverified"
        );

        let unverified = "id = \"v2\"\nkind = \"ic\"\n[provenance]\nsource = \"authored\"\nreviewed_by = \"\"\n[[pins]]\nname = \"a\"\nnumber = \"1\"\nelectrical_type = \"input\"\n";
        let reg = load_from_strs(&[("v2.synth.toml", unverified)]).unwrap();
        assert!(
            reg.lookup("v2").unwrap().is_unverified(),
            "empty reviewed_by = unverified"
        );

        let reviewed = "id = \"v3\"\nkind = \"ic\"\n[provenance]\nsource = \"authored\"\nreviewed_by = \"alice\"\n[[pins]]\nname = \"a\"\nnumber = \"1\"\nelectrical_type = \"input\"\n";
        let reg = load_from_strs(&[("v3.synth.toml", reviewed)]).unwrap();
        assert!(
            !reg.lookup("v3").unwrap().is_unverified(),
            "reviewed_by set = verified"
        );
    }

    #[test]
    fn embedded_seed_registry_is_available_without_disk() {
        let reg = embedded_registry();
        assert!(!reg.is_empty(), "embedded seed must carry parts");
        assert!(
            reg.lookup("rp2350").is_some(),
            "embedded seed must contain rp2350"
        );
    }

    #[test]
    fn user_overlay_merges_over_embedded_registry() {
        let tmp = std::env::temp_dir().join(format!("synth_overlay_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(
            tmp.join("local_led.synth.toml"),
            "id = \"local_led\"\nkind = \"led\"\n[[pins]]\nname = \"k\"\nnumber = \"1\"\nelectrical_type = \"output\"\n",
        )
        .unwrap();

        let res = load_user_overlay(embedded_registry().clone(), &tmp, false)
            .expect("overlay must merge");
        assert!(res.warnings.is_empty());
        assert!(res.registry.lookup("local_led").is_some());
        assert!(
            res.registry.lookup("rp2350").is_some(),
            "embedded parts survive the overlay"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// An environment holding exactly `pairs`.
    fn env(pairs: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_string())
        }
    }

    #[test]
    fn shipped_registry_dir_respects_env_override() {
        let lookup = env(&[
            ("SYNTH_SHIPPED_REGISTRY_DIR", "/tmp/synth_shipped_test"),
            ("XDG_DATA_HOME", "/xdg"),
        ]);
        let got = registry_dir(&lookup, "SYNTH_SHIPPED_REGISTRY_DIR", "shipped")
            .expect("override honoured");
        assert_eq!(got, PathBuf::from("/tmp/synth_shipped_test"));
    }

    #[test]
    fn registry_dirs_fall_back_to_xdg_then_home() {
        let xdg = env(&[("XDG_DATA_HOME", "/xdg"), ("HOME", "/home/u")]);
        assert_eq!(
            registry_dir(&xdg, "SYNTH_SHIPPED_REGISTRY_DIR", "shipped"),
            Some(PathBuf::from("/xdg/synth/registry/shipped"))
        );
        let home = env(&[("XDG_DATA_HOME", ""), ("HOME", "/home/u")]);
        assert_eq!(
            registry_dir(&home, "SYNTH_USER_REGISTRY_DIR", "parts"),
            Some(PathBuf::from("/home/u/.local/share/synth/registry/parts"))
        );
        assert_eq!(
            registry_dir(&env(&[]), "SYNTH_USER_REGISTRY_DIR", "parts"),
            None
        );
    }

    #[test]
    fn write_embedded_seed_is_idempotent_and_completes() {
        let tmp = std::env::temp_dir().join(format!("synth_install_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let target = tmp.join("parts");

        let first = write_embedded_seed(&target).expect("first install");
        assert!(first > 50, "seed has ~100 parts, wrote {first}");
        let rp = target.join("mcus/rp2350.synth.toml");
        assert!(rp.exists(), "subdirectory layout preserved");

        // Idempotent: second install overwrites in place, same count.
        let second = write_embedded_seed(&target).expect("second install");
        assert_eq!(first, second);

        // User-added files alongside survive (Tier-2 semantics).
        let extra = target.join("mcus/my_part.synth.toml");
        std::fs::write(&extra, "id = \"my_part\"\nkind = \"ic\"\n").unwrap();
        let _ = write_embedded_seed(&target);
        assert!(extra.exists(), "non-shipped files must survive install");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn user_registry_dir_respects_env_override() {
        let lookup = env(&[("SYNTH_USER_REGISTRY_DIR", "/tmp/synth_user_test")]);
        let got =
            registry_dir(&lookup, "SYNTH_USER_REGISTRY_DIR", "parts").expect("override honoured");
        assert_eq!(got, PathBuf::from("/tmp/synth_user_test"));
    }

    fn part_with_spice(spice: &str) -> String {
        format!(
            "id = \"spicey\"\nkind = \"regulator\"\n\
             [[pins]]\nname = \"vin\"\nnumber = \"1\"\nelectrical_type = \"power_input\"\n\
             [[pins]]\nname = \"vout\"\nnumber = \"2\"\nelectrical_type = \"power_output\"\n\
             [[pins]]\nname = \"gnd\"\nnumber = \"3\"\nelectrical_type = \"power_input\"\n\
             {spice}"
        )
    }

    #[test]
    fn a_malformed_spice_table_fails_at_load() {
        let toml = part_with_spice("[spice]\nsubckt = \"spicey\"\npin_order = [\"vin\"]\n");
        let err =
            load_from_strs(&[("spicey.synth.toml", &toml)]).expect_err("missing `file` field");
        assert!(
            err.to_string().contains("spicey.synth.toml"),
            "error must name the file: {err}"
        );
    }

    /// The model file is resolved only when a simulation runs, so `validate`
    /// and `export` must not require it to exist.
    #[test]
    fn a_spice_model_with_a_missing_file_still_loads() {
        let toml = part_with_spice(
            "[spice]\nfile = \"spice/does_not_exist.lib\"\nsubckt = \"spicey\"\n\
             pin_order = [\"vin\", \"gnd\", \"vout\"]\n\n[spice.params]\nrout = \"100m\"\n",
        );
        let reg = load_from_strs(&[("spicey.synth.toml", &toml)]).expect("shape is valid");
        let spice = reg
            .lookup("spicey")
            .expect("spicey")
            .spice
            .as_ref()
            .expect("spice table");
        assert_eq!(spice.file, "spice/does_not_exist.lib");
        assert_eq!(spice.params.get("rout").map(String::as_str), Some("100m"));
    }

    fn drive_part(drive: &str) -> String {
        format!(
            "id = \"drive_ic\"\nkind = \"ic\"\n\
             [[pins]]\nname = \"gpio5\"\nnumber = \"1\"\nelectrical_type = \"bidirectional\"\n\
             {drive}"
        )
    }

    const COMPLETE_DRIVE: &str = "[pins.drive]\nhigh_v = 3.3\nlow_v = 0.0\n\
         max_source_ma = 4.0\nmax_sink_ma = 4.0\noutput_resistance_ohm = 25.0\n\
         datasheet_ref = \"Table 5-1\"\n";

    #[test]
    fn a_pin_drive_without_datasheet_ref_is_a_load_error_naming_the_pin() {
        let toml = drive_part(
            "[pins.drive]\nhigh_v = 3.3\nlow_v = 0.0\nmax_source_ma = 4.0\nmax_sink_ma = 4.0\n",
        );
        let error = load_from_strs(&[("drive_ic.synth.toml", &toml)])
            .expect_err("datasheet_ref is required with drive data");
        assert!(
            matches!(&error, LoadError::InvalidPinDrive { pin, .. } if pin == "gpio5"),
            "{error:?}"
        );
        assert!(
            error.to_string().contains("gpio5") && error.to_string().contains("datasheet_ref"),
            "{error}"
        );
    }

    #[test]
    fn a_complete_pin_drive_loads_and_preserves_its_values() {
        let toml = drive_part(COMPLETE_DRIVE);
        let registry = load_from_strs(&[("drive_ic.synth.toml", &toml)]).expect("valid drive");
        let drive = registry
            .lookup("drive_ic")
            .expect("drive_ic")
            .find_pin("gpio5")
            .expect("gpio5")
            .drive
            .as_ref()
            .expect("drive block");
        assert_eq!(drive.high_v, 3.3);
        assert_eq!(drive.low_v, 0.0);
        assert_eq!(drive.max_source_ma, 4.0);
        assert_eq!(drive.max_sink_ma, 4.0);
        assert_eq!(drive.output_resistance_ohm, Some(25.0));
        assert_eq!(drive.datasheet_ref.as_deref(), Some("Table 5-1"));
    }

    #[test]
    fn a_pin_drive_with_unusable_numbers_is_a_load_error() {
        for (label, drive) in [
            (
                "non-finite high",
                COMPLETE_DRIVE.replace("high_v = 3.3", "high_v = nan"),
            ),
            (
                "zero source limit",
                COMPLETE_DRIVE.replace("max_source_ma = 4.0", "max_source_ma = 0.0"),
            ),
            (
                "negative sink limit",
                COMPLETE_DRIVE.replace("max_sink_ma = 4.0", "max_sink_ma = -1.0"),
            ),
            (
                "zero output resistance",
                COMPLETE_DRIVE.replace(
                    "output_resistance_ohm = 25.0",
                    "output_resistance_ohm = 0.0",
                ),
            ),
        ] {
            let toml = drive_part(&drive);
            let error = load_from_strs(&[("drive_ic.synth.toml", &toml)])
                .expect_err(&format!("{label} must fail"));
            assert!(
                matches!(&error, LoadError::InvalidPinDrive { pin, .. } if pin == "gpio5"),
                "{label}: {error:?}"
            );
        }
    }

    fn drive_part_with_type(electrical_type: &str, drive: &str) -> String {
        drive_part(drive).replace(
            "electrical_type = \"bidirectional\"",
            &format!("electrical_type = \"{electrical_type}\""),
        )
    }

    fn pwm_part(pwm: &str) -> String {
        format!(
            "id = \"pwm_ic\"\nkind = \"ic\"\n\
             [[pins]]\nname = \"gpio5\"\nnumber = \"1\"\nelectrical_type = \"bidirectional\"\n\
             {pwm}"
        )
    }

    const COMPLETE_PWM: &str = "[pins.pwm]\npwm_max_hz = 100000.0\ndatasheet_ref = \"Table 5-2\"\n";

    #[test]
    fn a_complete_pin_pwm_loads_and_preserves_its_values() {
        let registry = load_from_strs(&[("pwm_ic.synth.toml", &pwm_part(COMPLETE_PWM))])
            .expect("valid pwm block");
        let pwm = registry
            .lookup("pwm_ic")
            .expect("pwm_ic")
            .find_pin("gpio5")
            .expect("gpio5")
            .pwm
            .as_ref()
            .expect("pwm block");
        assert_eq!(pwm.pwm_max_hz, 100_000.0);
        assert_eq!(pwm.datasheet_ref, "Table 5-2");
    }

    #[test]
    fn a_pin_pwm_with_unusable_values_is_a_load_error() {
        for (label, pwm) in [
            (
                "zero frequency",
                COMPLETE_PWM.replace("pwm_max_hz = 100000.0", "pwm_max_hz = 0.0"),
            ),
            (
                "negative frequency",
                COMPLETE_PWM.replace("pwm_max_hz = 100000.0", "pwm_max_hz = -1.0"),
            ),
            (
                "empty datasheet_ref",
                COMPLETE_PWM.replace("datasheet_ref = \"Table 5-2\"", "datasheet_ref = \" \""),
            ),
        ] {
            let error = load_from_strs(&[("pwm_ic.synth.toml", &pwm_part(&pwm))])
                .expect_err(&format!("{label} must fail"));
            assert!(
                matches!(&error, LoadError::InvalidPinPwm { pin, .. } if pin == "gpio5"),
                "{label}: {error:?}"
            );
        }
    }

    #[test]
    fn a_pin_pwm_requires_an_output_capable_electrical_type() {
        let input = pwm_part(COMPLETE_PWM)
            .replace("id = \"pwm_ic\"", "id = \"pwm_in\"")
            .replace(
                "electrical_type = \"bidirectional\"",
                "electrical_type = \"input\"",
            );
        let error =
            load_from_strs(&[("pwm_in.synth.toml", &input)]).expect_err("input pin cannot pwm");
        assert!(error.to_string().contains("output-capable"), "{error}");
    }

    /// Only pins that can drive a net may carry datasheet drive data: the
    /// registry README lists output, three-statable, open-drain and
    /// bidirectional, never an input or passive terminal.
    #[test]
    fn a_pin_drive_requires_an_output_capable_electrical_type() {
        for electrical_type in ["input", "power_input", "passive", "unclassified"] {
            let toml = drive_part_with_type(electrical_type, COMPLETE_DRIVE);
            let error = load_from_strs(&[("drive_ic.synth.toml", &toml)])
                .expect_err(&format!("drive on a {electrical_type} pin must fail"));
            assert!(
                matches!(&error, LoadError::InvalidPinDrive { pin, .. } if pin == "gpio5"),
                "{electrical_type}: {error:?}"
            );
            assert!(
                error.to_string().contains("output-capable"),
                "{electrical_type}: {error}"
            );
        }
        for electrical_type in [
            "output",
            "three_statable",
            "open_drain_low",
            "open_drain_high",
            "bidirectional",
        ] {
            let toml = drive_part_with_type(electrical_type, COMPLETE_DRIVE);
            load_from_strs(&[("drive_ic.synth.toml", &toml)])
                .unwrap_or_else(|error| panic!("drive on a {electrical_type} pin: {error}"));
        }
    }

    #[test]
    fn a_pin_drive_rejects_non_positive_level_order_and_negative_levels() {
        for (label, drive) in [
            (
                "high equal to low",
                COMPLETE_DRIVE.replace("low_v = 0.0", "low_v = 3.3"),
            ),
            (
                "high below low",
                COMPLETE_DRIVE.replace("low_v = 0.0", "low_v = 5.0"),
            ),
            (
                "negative high",
                COMPLETE_DRIVE.replace("high_v = 3.3", "high_v = -0.1"),
            ),
            (
                "negative low",
                COMPLETE_DRIVE.replace("low_v = 0.0", "low_v = -0.1"),
            ),
        ] {
            let toml = drive_part(&drive);
            let error = load_from_strs(&[("drive_ic.synth.toml", &toml)])
                .expect_err(&format!("{label} must fail"));
            assert!(
                matches!(&error, LoadError::InvalidPinDrive { pin, .. } if pin == "gpio5"),
                "{label}: {error:?}"
            );
        }
    }

    #[test]
    fn malformed_spice_model_shapes_are_rejected_at_load() {
        let cases = [
            (
                "empty file",
                "[spice]\nfile = \"\"\nsubckt = \"s\"\npin_order = [\"vin\"]\n",
            ),
            (
                "empty subckt",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"\"\npin_order = [\"vin\"]\n",
            ),
            (
                "empty pin_order",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = []\n",
            ),
            (
                "empty pin name",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\", \"\"]\n",
            ),
            (
                "duplicate pin",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\", \"vin\"]\n",
            ),
            (
                "empty param name",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\"]\n\
                 [spice.params]\n\"\" = \"1\"\n",
            ),
            (
                "invalid param name",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\"]\n\
                 [spice.params]\n\"1bad\" = \"1\"\n",
            ),
            (
                "empty param value",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\"]\n\
                 [spice.params]\nrout = \"\"\n",
            ),
            (
                "whitespace in param value",
                "[spice]\nfile = \"m.lib\"\nsubckt = \"s\"\npin_order = [\"vin\"]\n\
                 [spice.params]\nrout = \"1 0m\"\n",
            ),
        ];
        for (label, spice) in cases {
            let toml = part_with_spice(spice);
            let err = load_from_strs(&[("spicey.synth.toml", &toml)])
                .expect_err(&format!("{label} must fail"));
            assert!(
                err.to_string().contains("spicey.synth.toml"),
                "{label}: error must name the file: {err}"
            );
            assert!(
                matches!(err, LoadError::InvalidSpiceModel { .. }),
                "{label}: expected InvalidSpiceModel, got {err:?}"
            );
        }
    }

    #[test]
    fn a_mating_seat_must_be_inside_the_overhang_range() {
        let load = |extra: &str| {
            let toml = format!(
                "id = \"t_conn\"\nkind = \"connector\"\n\
                 [footprint_dimensions]\nwidth_mm = 9.0\nheight_mm = 7.0\n\
                 mating_face = \"bottom\"\n{extra}\n\
                 [[pins]]\nname = \"p1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n"
            );
            load_from_strs(&[("t_conn.synth.toml", toml.as_str())]).is_ok()
        };
        let plane = "mating_plane_offset_mm = 3.0\nmating_overhang_mm = [-0.5, 0.5]";
        assert!(load(&format!("{plane}\nmating_seat_mm = 0.46")));
        assert!(!load(&format!("{plane}\nmating_seat_mm = 0.6")));
        assert!(!load("mating_seat_mm = 0.0"), "needs a plane");
    }

    #[test]
    fn a_battery_holder_with_a_mating_face_is_rejected() {
        let load = |footprint: &str, face: &str| {
            let toml = format!(
                "id = \"t_cell\"\nkind = \"connector\"\nkicad_footprint = \"{footprint}\"\n\
                 [footprint_dimensions]\nwidth_mm = 9.0\nheight_mm = 7.0\n{face}\n\
                 [[pins]]\nname = \"p1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n"
            );
            load_from_strs(&[("t_cell.synth.toml", toml.as_str())]).is_ok()
        };
        let holder = "Battery:BatteryHolder_Keystone_3000_1x12mm";
        assert!(!load(holder, "mating_face = \"top\""));
        assert!(load(holder, ""));
        assert!(load("Connector_USB:USB_A_Test", "mating_face = \"top\""));
    }

    /// TOML reads `nan` and `inf` as floats; a mating plane at either is no
    /// position, and NaN would pass every range comparison.
    #[test]
    fn a_non_finite_mating_plane_is_rejected() {
        for (key, value) in [
            ("mating_plane_offset_mm", "nan"),
            ("mating_plane_offset_mm", "inf"),
            ("mating_overhang_mm", "[0.0, nan]"),
            ("mating_overhang_mm", "[-inf, 0.5]"),
            ("mating_seat_mm", "nan"),
        ] {
            let offset = if key == "mating_plane_offset_mm" {
                String::new()
            } else {
                "mating_plane_offset_mm = 3.0\n".to_string()
            };
            let toml = format!(
                "id = \"t_conn\"\nkind = \"connector\"\n\
                 [footprint_dimensions]\nwidth_mm = 9.0\nheight_mm = 7.0\n\
                 mating_face = \"bottom\"\n{offset}{key} = {value}\n\
                 [[pins]]\nname = \"p1\"\nnumber = \"1\"\nelectrical_type = \"passive\"\n"
            );
            let err = load_from_strs(&[("t_conn.synth.toml", toml.as_str())])
                .expect_err("a non-finite mating value must not load");
            assert!(
                matches!(&err, LoadError::InvalidFootprintDimensions { message, .. } if message.contains("finite")),
                "{key} = {value}: {err:?}"
            );
        }
    }
}
