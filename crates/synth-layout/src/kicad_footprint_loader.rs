// SPDX-License-Identifier: Apache-2.0

//! Read KiCad bundled footprint files (`*.kicad_mod`) and extract
//! the geometric primitives the placer / router need.
//!
//! Footprints live at
//! `<bundled_dir>/<lib>.pretty/<name>.kicad_mod` on a stock install.
//! `<bundled_dir>` is `/usr/share/kicad/footprints` on Linux,
//! `/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints`
//! on macOS, and elsewhere for a Flatpak, Snap or Windows install.
//! `KICAD_FOOTPRINT_DIR` comes first, then KiCad's own
//! `KICAD10_FOOTPRINT_DIR` and `KICAD9_FOOTPRINT_DIR`.
//!
//! Phase 7 slice 1C exposes two helpers:
//!
//! - [`courtyard_bbox`] — the F.CrtYd / B.CrtYd rectangle that the
//!   placer must keep clear of every other component. Slice 2's
//!   constraint solver uses this for collision avoidance.
//! - [`pads`] — pad number, centre, size, layers. Phase 8 (routing)
//!   needs this for net assignment to pads and trace endpoints.
//!
//! ## Parsing approach
//!
//! `*.kicad_mod` files are s-expressions but we don't pull in a
//! parser. The geometry we need lives in flat `(fp_rect ...)`,
//! `(fp_line ...)`, and `(pad ...)` blocks with predictable
//! field order. A scan-and-extract approach (find the block,
//! pull the named `(start ...)` / `(end ...)` / `(at ...)` /
//! `(size ...)` sub-fields) is ~150 LOC and matches the s-exp
//! scanner already used by `kicad_lib_loader` for symbols.
//!
//! Returns `None` when the bundled footprint directory isn't
//! installed locally (CI without KiCad). Callers fall back to
//! the symbol-bbox approximation in
//! [`super::body_size_for_part`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// Resolve the directories searched for a `<lib>.pretty/<name>.kicad_mod`,
/// most specific first.
///
/// The user's own footprints come first: `SYNTH_USER_FOOTPRINT_DIR` (imported
/// parts write here), the `footprints` directory beside the user registry's
/// parts, and any directory a surface registered from its `user_registry`
/// argument. The parts-beside path is where a board import writes each of the
/// board's own footprints next to the generated part that names it. A name in
/// any one of them shadows the stock library, which is what lets an imported
/// board export with the pads it actually has.
fn user_footprint_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = std::env::var_os("SYNTH_USER_FOOTPRINT_DIR")
        .map(PathBuf::from)
        .filter(|dir| dir.is_dir())
    {
        roots.push(dir);
    }
    if let Some(dir) = synth_registry::user_registry_dir()
        .map(|dir| dir.join("footprints"))
        .filter(|dir| dir.is_dir())
    {
        roots.push(dir);
    }
    // A surface given a user registry as an argument (the MCP tools,
    // `--user-registry`) registers its footprint directory here, so the
    // boards that surface imports resolve their own footprints without the
    // caller also having to set the environment.
    for dir in registered_roots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .filter(|dir| dir.is_dir())
    {
        if !roots.contains(dir) {
            roots.push(dir.clone());
        }
    }
    // Platform packages may keep imported footprints beside the generated
    // part definitions instead of in the registry-wide `footprints/` folder.
    // The user-registry root is the parent of the registered `footprints/`
    // directory, so include this conventional package-local location too.
    let registry_roots: Vec<_> = roots
        .iter()
        .filter(|dir| dir.file_name().is_some_and(|name| name == "footprints"))
        .filter_map(|dir| dir.parent().map(Path::to_path_buf))
        .collect();
    for registry in registry_roots {
        if let Some(dir) = platform_part_footprint_root(&registry)
            && !roots.contains(&dir)
        {
            // Package-local copies are the most specific user overlay and
            // must win over a registry-wide library with the same nickname.
            roots.insert(0, dir);
        }
    }
    roots
}

fn platform_part_footprint_root(registry: &Path) -> Option<PathBuf> {
    let dir = registry.join("prototype/parts/footprints");
    dir.is_dir().then_some(dir)
}

/// User footprint directories a surface resolved from an argument.
///
/// Additive and process-lifetime, like the environment roots: a board
/// imported through one registry can be exported through another in the same
/// process without the first one's footprints vanishing.
fn registered_roots() -> &'static Mutex<Vec<PathBuf>> {
    static ROOTS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    ROOTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Register `<user registry>/footprints` for footprint resolution.
///
/// The caller has already chosen the registry for this import or export; this
/// is what makes the board's own `.kicad_mod` copies resolvable when the user
/// registry came from an argument rather than `SYNTH_USER_REGISTRY_DIR`. The
/// most recently registered directory takes precedence, while earlier ones
/// remain available as fallbacks for other boards handled by the same process.
pub fn register_user_footprint_dir(dir: PathBuf) {
    let mut roots = registered_roots()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    prioritize_user_footprint_root(&mut roots, dir);
}

fn prioritize_user_footprint_root(roots: &mut Vec<PathBuf>, dir: PathBuf) {
    roots.retain(|root| root != &dir);
    roots.insert(0, dir);
}

/// The variables that name KiCad's footprint directory: Synth's own override
/// first, then the ones KiCad itself reads.
const FOOTPRINT_DIR_VARS: [&str; 3] = [
    "KICAD_FOOTPRINT_DIR",
    "KICAD10_FOOTPRINT_DIR",
    "KICAD9_FOOTPRINT_DIR",
];

/// Where a KiCad install keeps its footprints, by packaging. `~` is the
/// user's home.
const FOOTPRINT_DIRS: [&str; 8] = [
    "/usr/share/kicad/footprints",
    "/usr/local/share/kicad/footprints",
    "/Applications/KiCad/KiCad.app/Contents/SharedSupport/footprints",
    "/var/lib/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad/footprints",
    "~/.local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad/footprints",
    "/snap/kicad/current/usr/share/kicad/footprints",
    "C:\\Program Files\\KiCad\\10.0\\share\\kicad\\footprints",
    "C:\\Program Files\\KiCad\\9.0\\share\\kicad\\footprints",
];

/// The footprint directories to search, given how to read a variable and
/// whether a directory exists.
fn footprint_roots_from(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    is_dir: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let home = var("HOME").map(PathBuf::from);
    let named = FOOTPRINT_DIR_VARS
        .iter()
        .filter_map(|name| var(name))
        .map(PathBuf::from);
    let stock = FOOTPRINT_DIRS
        .iter()
        .filter_map(|dir| match dir.strip_prefix("~/") {
            Some(rest) => home.as_ref().map(|home| home.join(rest)),
            None => Some(PathBuf::from(dir)),
        });
    let mut roots: Vec<PathBuf> = Vec::new();
    for dir in named.chain(stock) {
        if is_dir(&dir) && !roots.contains(&dir) {
            roots.push(dir);
        }
    }
    roots
}

/// KiCad's own footprint directories: the explicit override, then the
/// variables KiCad reads, then the stock installs.
fn stock_footprint_roots() -> Vec<PathBuf> {
    footprint_roots_from(|name| std::env::var_os(name), Path::is_dir)
}

fn footprint_file(root: &Path, lib: &str, name: &str) -> PathBuf {
    root.join(format!("{lib}.pretty"))
        .join(format!("{name}.kicad_mod"))
}

fn footprint_path(lib_id: &str) -> Option<PathBuf> {
    let (lib, name) = lib_id.split_once(':')?;
    // A user copy shadows the stock library, but only when it exists: a name
    // the user does not have must still resolve to the path a stock read
    // would use, so the cache key for that name does not move.
    for root in user_footprint_roots() {
        let path = footprint_file(&root, lib, name);
        if path.is_file() {
            return Some(path);
        }
    }
    stock_footprint_roots()
        .first()
        .map(|root| footprint_file(root, lib, name))
}

/// Whether KiCad's own library carries `lib_id`, ignoring the user's
/// directories. Import uses this to decide whether a board's embedded copy has
/// to be written: a stock footprint still comes from KiCad.
#[must_use]
pub fn bundled_footprint_exists(lib_id: &str) -> bool {
    let Some((lib, name)) = lib_id.split_once(':') else {
        return false;
    };
    stock_footprint_roots()
        .iter()
        .any(|root| footprint_file(root, lib, name).is_file())
}

/// Read the installed KiCad library's footprint text, ignoring user overlays.
/// Project import uses this to detect board-local edits to a stock footprint.
#[must_use]
pub fn stock_footprint_text(lib_id: &str) -> Option<String> {
    let (lib, name) = lib_id.split_once(':')?;
    stock_footprint_roots()
        .into_iter()
        .map(|root| footprint_file(&root, lib, name))
        .find_map(|path| std::fs::read_to_string(path).ok())
}

/// Read pad-specific zone-connection overrides from a KiCad footprint text.
/// The map omits pads that inherit the footprint or zone default.
#[must_use]
pub fn pad_zone_connects_from_text(text: &str) -> std::collections::BTreeMap<String, u8> {
    let mut out = std::collections::BTreeMap::new();
    let mut pos = 0;
    while let Some(start) = find_next_block(text, pos, &["(pad "]) {
        let Some(end) = balanced_paren_end(text, start) else {
            break;
        };
        let block = &text[start..end];
        let zone_connect = block
            .find("(zone_connect ")
            .and_then(|index| block[index + "(zone_connect ".len()..].split(')').next())
            .and_then(|value| value.trim().parse::<u8>().ok());
        if let Some(pad) = parse_pad(block)
            && let Some(zone_connect) = zone_connect
        {
            out.insert(pad.number, zone_connect);
        }
        pos = end;
    }
    out
}

/// Whether `lib_id` resolves to a footprint, from the user's directories or
/// KiCad's; when it does not, the stock library's names closest to it. `None`
/// when KiCad's footprint library is not installed here, so absence proves
/// nothing, or when `lib_id` is not of the form `Library:Name`.
#[must_use]
pub fn footprint_lookup(lib_id: &str) -> Option<synth_registry::NameLookup> {
    use synth_registry::{NameLookup, nearest_names};
    let (lib, name) = lib_id.split_once(':')?;
    if footprint_available(lib_id) {
        return Some(NameLookup::Found);
    }
    let roots = stock_footprint_roots();
    if roots.is_empty() {
        return None;
    }
    // The same name in another library first: a footprint filed under the
    // library it seems to belong in rather than the one KiCad uses.
    let mut nearest: Vec<String> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root).ok())
        .flat_map(Iterator::flatten)
        .filter_map(|entry| {
            let library = entry
                .file_name()
                .to_str()?
                .strip_suffix(".pretty")?
                .to_string();
            entry
                .path()
                .join(format!("{name}.kicad_mod"))
                .is_file()
                .then(|| format!("{library}:{name}"))
        })
        .collect();
    nearest.sort();
    let names: Vec<String> = roots
        .iter()
        .filter_map(|root| std::fs::read_dir(root.join(format!("{lib}.pretty"))).ok())
        .flat_map(Iterator::flatten)
        .filter_map(|e| {
            e.file_name()
                .to_str()?
                .strip_suffix(".kicad_mod")
                .map(str::to_string)
        })
        .collect();
    nearest.extend(
        nearest_names(name, &names, 3)
            .into_iter()
            .map(|name| format!("{lib}:{name}")),
    );
    nearest.truncate(3);
    Some(NameLookup::Absent { nearest })
}

/// Whether a `.kicad_mod` for `lib_id` exists.
///
/// Resolution is about the file, not its pads: a logo, a fiducial or a
/// mounting hole can legitimately carry none, and the exporter inlines the
/// file as it is, so there is nothing to guess.
#[must_use]
pub fn footprint_available(lib_id: &str) -> bool {
    footprint_path(lib_id).is_some_and(|path| path.is_file())
}

fn read_footprint(lib_id: &str) -> Option<String> {
    std::fs::read_to_string(footprint_path(lib_id)?).ok()
}

/// One value derived from a footprint file: not computed yet, computed, or
/// computed to "this file has none". The third state matters because a file
/// with no courtyard or no pads must not be re-read either.
#[derive(Default)]
enum Cached<T> {
    #[default]
    Missing,
    Found(T),
    Absent,
}

/// Parsed values derived from one footprint file. Read failures are never
/// cached: only a successful parse can produce `Found` or `Absent`.
#[derive(Default)]
struct CachedFootprint {
    /// The file's mtime, tracked only for `SYNTH_USER_FOOTPRINT_DIR` files.
    modified: Option<SystemTime>,
    pads: Cached<Vec<Pad>>,
    courtyard: Cached<(f64, f64, f64, f64)>,
}

fn cache() -> &'static Mutex<HashMap<PathBuf, CachedFootprint>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedFootprint>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Drop every memoized footprint. Called when the registry is loaded again,
/// so a reload can never serve a value from before it.
pub fn clear_cache() {
    cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
}

fn cached<T: Clone>(
    lib_id: &str,
    field: fn(&mut CachedFootprint) -> &mut Cached<T>,
    parse: fn(&str) -> Option<T>,
) -> Option<T> {
    let path = footprint_path(lib_id)?;
    // User footprints are written while the process runs; their mtime is the
    // invalidation key. Bundled KiCad files are immutable in-process.
    let watch_mtime = user_footprint_roots()
        .iter()
        .any(|root| path.starts_with(root));
    let mut entries = cache()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let modified = if watch_mtime {
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok();
        if modified.is_none() {
            // Missing or unreadable now: answer exactly as a fresh read would.
            entries.remove(&path);
            return None;
        }
        modified
    } else {
        None
    };
    if let Some(entry) = entries.get_mut(&path) {
        if watch_mtime && entry.modified != modified {
            *entry = CachedFootprint {
                modified,
                ..CachedFootprint::default()
            };
        }
        if let Cached::Found(value) = field(entry) {
            return Some(value.clone());
        }
        if matches!(field(entry), Cached::Absent) {
            return None;
        }
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let value = parse(&text);
    let entry = entries.entry(path).or_default();
    if watch_mtime {
        entry.modified = modified;
    }
    *field(entry) = match &value {
        Some(value) => Cached::Found(value.clone()),
        None => Cached::Absent,
    };
    value
}

/// Resolve only the Tier-2 user footprint directory (set via
/// `SYNTH_USER_FOOTPRINT_DIR`). Returns `None` when unset or not a directory.
pub fn user_footprint_dir() -> Option<PathBuf> {
    let env = std::env::var("SYNTH_USER_FOOTPRINT_DIR").ok()?;
    let p = PathBuf::from(env);
    p.is_dir().then_some(p)
}

/// Enumerate every `<lib>.pretty` directory under the user footprint
/// directories (Tier-2 imports from `synth part import-lcsc`, and the copies a
/// board import writes beside its generated parts), paired with the library
/// nickname. The exporter registers these in the project's `fp-lib-table` so
/// inlined footprint references resolve without a "library not found" warning.
pub fn user_footprint_libs() -> Vec<(String, PathBuf)> {
    user_footprint_libs_from_roots(&user_footprint_roots())
}

fn user_footprint_libs_from_roots(roots: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    for dir in roots {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir()
                && let Some(ext) = path.extension().and_then(|e| e.to_str())
                && ext.eq_ignore_ascii_case("pretty")
                && let Some(name) = path.file_stem().and_then(|s| s.to_str())
                && !out.iter().any(|(existing, _)| existing == name)
            {
                out.push((name.to_string(), path));
            }
        }
    }
    out
}

/// Top-level child heads that the PCB emitter overrides on the
/// instance and must therefore strip from the embedded body.
const INSTANCE_OVERRIDES: &[&str] = &[
    // Metadata KiCad supplies itself.
    "version",
    "generator",
    "generator_version",
    // The footprint's own `(layer "F.Cu")` clashes with the
    // placement layer we set per instance (Top/Bottom).
    "layer",
    // Documentation strings — keep the file small; pcbnew
    // doesn't need them on instances.
    "descr",
    "tags",
    // What an older KiCad wrote on a placed footprint: its place in the
    // schematic and when it was last touched. A footprint taken from a board
    // carries them, and they are one part's, not the footprint's.
    "path",
    "tstamp",
    "tedit",
];

/// The kinds of `fp_text` an older KiCad used for what are now the
/// `Reference` and `Value` properties. KiCad still reads them as such, so one
/// left in the body renames every part that uses the footprint.
const TEXT_OVERRIDES: &[&str] = &["reference", "value"];

/// Property names that the PCB instance always overrides.
const PROPERTY_OVERRIDES: &[&str] = &[
    "Reference",
    "Value",
    "Footprint",
    "Datasheet",
    "Description",
];

/// Read the named footprint's `.kicad_mod` and return the
/// **inner body** — everything between `(footprint "<name>"` and
/// the final close paren, *minus* the children the PCB emitter
/// sets per-instance (`INSTANCE_OVERRIDES` heads and
/// `PROPERTY_OVERRIDES` property names).
///
/// The returned text is meant to be wrapped as a `Sexp::Raw` and
/// embedded inside a `(footprint "Lib:Name" ...)` instance in
/// the exporter's `.kicad_pcb`. The instance supplies its own
/// header (lib_id, layer, uuid, at, Reference, Value); this body
/// contributes the geometry (`fp_line`, `pad`, `model`, ...).
///
/// Without this, KiCad's DRC flags `lib_footprint_mismatch` for
/// every instance because the file references a footprint
/// definition that isn't cached inline. With it, the .kicad_pcb
/// is self-contained the same way our .kicad_sch is.
///
/// Returns `None` when the bundled footprint directory isn't
/// installed locally or the file is missing — the caller falls
/// back to instance-only emission and pcbnew shows a
/// "no body cached" warning rather than failing to open.
/// The variable that KiCad expands to its 3D-model directory. A model path
/// goes into the board with it, never with a directory of this machine, so
/// the board finds its models wherever it is opened.
pub const MODEL_VAR: &str = "${KICAD10_3DMODEL_DIR}";

/// What older footprints call the same directory.
const OLD_MODEL_VARS: [&str; 5] = [
    "${KICAD9_3DMODEL_DIR}",
    "${KICAD8_3DMODEL_DIR}",
    "${KICAD7_3DMODEL_DIR}",
    "${KICAD6_3DMODEL_DIR}",
    "${KISYS3DMOD}",
];

/// The variables that name KiCad's 3D-model directory on this machine.
const MODEL_DIR_VARS: [&str; 2] = ["KICAD10_3DMODEL_DIR", "KICAD9_3DMODEL_DIR"];

/// Read KiCad's configured path variables. Configure Paths values live in
/// `kicad_common.json`; they are not necessarily exported to this process.
fn configured_model_dirs(config_home: Option<&Path>) -> Vec<(String, std::ffi::OsString)> {
    let Some(home) = config_home else {
        return Vec::new();
    };
    let Ok(versions) = std::fs::read_dir(home) else {
        return Vec::new();
    };
    let mut versions: Vec<_> = versions
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .collect();
    // Prefer the newest KiCad config when multiple installed versions define
    // the same variable. Version directory names sort lexically for supported
    // KiCad series (for example 10.0 before 9.0).
    versions.sort_by_key(|entry| std::cmp::Reverse(entry.file_name()));

    versions
        .into_iter()
        .flat_map(|version| {
            let file = version.path().join("kicad_common.json");
            let Ok(data) = std::fs::read(file) else {
                return Vec::new();
            };
            let Ok(json) = serde_json::from_slice::<serde_json::Value>(&data) else {
                return Vec::new();
            };
            MODEL_DIR_VARS
                .iter()
                .filter_map(move |name| {
                    json.get("environment")?
                        .get("vars")?
                        .get(*name)?
                        .as_str()
                        .map(|value| ((*name).to_owned(), std::ffi::OsString::from(value)))
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

fn kicad_config_home(var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    if let Some(home) = var("KICAD_CONFIG_HOME") {
        return Some(PathBuf::from(home));
    }
    #[cfg(target_os = "windows")]
    let base = var("APPDATA").map(PathBuf::from)?;
    #[cfg(target_os = "macos")]
    let base = PathBuf::from(var("HOME")?).join("Library/Preferences");
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| var("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("kicad"))
}

/// Where KiCad's 3D models are on this machine, given how to read a variable
/// and whether a directory exists: the directory a variable names, or else
/// the `3dmodels` beside a footprint directory.
fn model_dir_from(
    var: impl Fn(&str) -> Option<std::ffi::OsString>,
    configured: impl Fn(&str) -> Option<std::ffi::OsString>,
    is_dir: impl Fn(&Path) -> bool,
    footprint_roots: &[PathBuf],
) -> PathBuf {
    let named = MODEL_DIR_VARS
        .iter()
        .filter_map(|name| var(name).or_else(|| configured(name)))
        .map(PathBuf::from);
    let beside = footprint_roots
        .iter()
        .filter_map(|root| Some(root.parent()?.join("3dmodels")));
    let mut dirs = named.chain(beside);
    let fallback = PathBuf::from("/usr/share/kicad/3dmodels");
    dirs.find(|dir| is_dir(dir)).unwrap_or(fallback)
}

/// The file on this machine that a model path of a footprint names.
#[must_use]
pub fn model_file(path: &str) -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let dir = DIR.get_or_init(|| {
        model_dir_from(
            |name| std::env::var_os(name),
            {
                let configured = configured_model_dirs(
                    kicad_config_home(|name| std::env::var_os(name)).as_deref(),
                );
                move |name| {
                    configured
                        .iter()
                        .find(|(key, _)| key == name)
                        .map(|(_, value)| value.clone())
                }
            },
            Path::is_dir,
            &stock_footprint_roots(),
        )
    });
    match path.strip_prefix(MODEL_VAR) {
        Some(rest) => dir.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(path),
    }
}

pub fn inline_body(lib_id: &str) -> Option<String> {
    let mut text = read_footprint(lib_id)?;
    for old in OLD_MODEL_VARS {
        if text.contains(old) {
            text = text.replace(old, MODEL_VAR);
        }
    }
    let body_start = footprint_body_start(&text)?;
    let body_end = find_matching_close(&text, body_start)?;
    let body = &text[body_start..body_end];
    Some(filter_overrides(body))
}

/// Offset just past the closing quote of the outer
/// `(footprint "<name>"` — i.e. the first byte at which top-level
/// children start.
fn footprint_body_start(text: &str) -> Option<usize> {
    let open = text.find("(footprint")?;
    let after_kw = open + "(footprint".len();
    let rest = &text[after_kw..];
    let q1 = rest.find('"')? + 1;
    let q2 = rest[q1..].find('"')? + q1 + 1;
    Some(after_kw + q2)
}

/// Given an offset that sits inside an open `(footprint ...)`,
/// return the offset of the matching close paren.
fn find_matching_close(text: &str, from: usize) -> Option<usize> {
    let mut depth = 1_i32;
    for (i, b) in text.as_bytes().iter().enumerate().skip(from) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Walk top-level children of `body` and emit only those that
/// aren't in [`INSTANCE_OVERRIDES`] (by head atom) and aren't a
/// [`PROPERTY_OVERRIDES`] property.
fn filter_overrides(body: &str) -> String {
    let bytes = body.as_bytes();
    let mut out = String::with_capacity(body.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            out.push(bytes[i] as char);
            i += 1;
            continue;
        }
        if bytes[i] != b'(' {
            out.push(bytes[i] as char);
            i += 1;
            continue;
        }
        let Some(end) = find_matching_close(body, i + 1) else {
            out.push_str(&body[i..]);
            break;
        };
        let block = &body[i..=end];
        if should_keep_block(block) {
            out.push_str(block);
        }
        i = end + 1;
    }
    out
}

fn should_keep_block(block: &str) -> bool {
    let head = block
        .trim_start_matches('(')
        .split(|c: char| c.is_ascii_whitespace() || c == '(' || c == ')')
        .next()
        .unwrap_or("");
    if INSTANCE_OVERRIDES.contains(&head) {
        return false;
    }
    if head == "fp_text" {
        let kind = block["(fp_text".len()..].split_whitespace().next();
        if kind.is_some_and(|kind| TEXT_OVERRIDES.contains(&kind)) {
            return false;
        }
    }
    if head == "property" {
        let after = &block["(property".len()..];
        if let Some(q1) = after.find('"') {
            let rest = &after[q1 + 1..];
            if let Some(q2) = rest.find('"') {
                let name = &rest[..q2];
                if PROPERTY_OVERRIDES.contains(&name) {
                    return false;
                }
            }
        }
    }
    true
}

/// The footprint's courtyard (the keep-out rectangle the placer must respect):
/// the box around everything drawn on `F.CrtYd`. Returns
/// `None` when:
/// - KiCad isn't installed locally;
/// - the footprint file doesn't exist;
/// - the footprint has no `F.CrtYd` geometry (rare; almost every
///   KiCad-bundled footprint declares one).
///
/// Return `(center_offset_x_mm, center_offset_y_mm, width_mm, height_mm)` of the footprint's courtyard.
pub fn courtyard_rect(lib_id: &str) -> Option<(f64, f64, f64, f64)> {
    held(
        lib_id,
        |held| &mut held.courtyards,
        || {
            cached(
                lib_id,
                |entry| &mut entry.courtyard,
                courtyard_rect_from_text,
            )
        },
    )
}

/// What the lookups answered while a [`Hold`] is alive.
#[derive(Default)]
struct Held {
    holds: usize,
    courtyards: HashMap<String, Option<(f64, f64, f64, f64)>>,
    pads: HashMap<String, Option<Vec<Pad>>>,
}

fn held_state() -> &'static std::sync::RwLock<Held> {
    static HELD: OnceLock<std::sync::RwLock<Held>> = OnceLock::new();
    HELD.get_or_init(|| std::sync::RwLock::new(Held::default()))
}

/// While one of these is alive, a footprint is looked up on disk once and
/// answered from memory after.
///
/// Every lookup otherwise asks the file system which directories exist and
/// whether a user's copy changed, so that a footprint written while the
/// process runs is seen. A placement search asks for the same few courtyards
/// millions of times and no footprint changes under it: it holds the answers
/// for as long as it runs. The last hold dropped forgets them all.
#[must_use]
#[derive(Debug)]
pub struct Hold(());

/// Start holding footprint answers; see [`Hold`].
pub fn hold() -> Hold {
    held_state()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .holds += 1;
    Hold(())
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = held_state()
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        held.holds -= 1;
        if held.holds == 0 {
            held.courtyards.clear();
            held.pads.clear();
        }
    }
}

fn held<T: Clone>(
    lib_id: &str,
    map: fn(&mut Held) -> &mut HashMap<String, Option<T>>,
    lookup: impl FnOnce() -> Option<T>,
) -> Option<T> {
    {
        let mut state = held_state()
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.holds == 0 {
            drop(state);
            return lookup();
        }
        if let Some(answer) = map(&mut state).get(lib_id) {
            return answer.clone();
        }
    }
    let answer = lookup();
    let mut state = held_state()
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if state.holds > 0 {
        map(&mut state).insert(lib_id.to_owned(), answer.clone());
    }
    answer
}

/// [`courtyard_rect`] for a footprint file's text: `(center_x, center_y, width,
/// height)` of everything drawn on `F.CrtYd`, lines, rectangles, arcs, circles
/// and polygons alike. A footprint whose courtyard is a circle or a polygon,
/// such as a radial capacitor or a mounting hole, is measured whole instead of
/// being taken for one with no courtyard.
#[must_use]
pub fn courtyard_rect_from_text(text: &str) -> Option<(f64, f64, f64, f64)> {
    let (min_x, min_y, max_x, max_y) = courtyard_extent_from_text(text)?;
    Some((
        f64::midpoint(min_x, max_x),
        f64::midpoint(min_y, max_y),
        max_x - min_x,
        max_y - min_y,
    ))
}

/// Every `(xy x y)` point in `block`.
fn all_xy(block: &str) -> Vec<(f64, f64)> {
    let mut points = Vec::new();
    let mut rest = block;
    while let Some(index) = rest.find("(xy ") {
        if let Some(point) = xy_after(&rest[index..], "(xy ") {
            points.push(point);
        }
        rest = &rest[index + "(xy ".len()..];
    }
    points
}

/// The bounding box of everything drawn on `F.CrtYd` in a footprint file's text:
/// lines, rectangles, arcs (start, middle and end), circles and polygons. A
/// courtyard drawn with arcs or a circle is measured whole, where reading only
/// its lines can give a height of zero. `(min_x, min_y, max_x, max_y)`, or `None`
/// when nothing is drawn there.
#[must_use]
pub fn courtyard_extent_from_text(text: &str) -> Option<(f64, f64, f64, f64)> {
    let mut extent: Option<(f64, f64, f64, f64)> = None;
    let mut include = |x: f64, y: f64| {
        extent = Some(match extent {
            None => (x, y, x, y),
            Some((a, b, c, d)) => (a.min(x), b.min(y), c.max(x), d.max(y)),
        });
    };
    let mut pos = 0;
    while let Some(start) = find_next_block(
        text,
        pos,
        &["(fp_rect", "(fp_line", "(fp_arc", "(fp_circle", "(fp_poly"],
    ) {
        let Some(end) = balanced_paren_end(text, start) else {
            break;
        };
        let block = &text[start..end];
        pos = end;
        if !block_contains_layer(block, "F.CrtYd") {
            continue;
        }
        if block.starts_with("(fp_circle") {
            if let (Some((cx, cy)), Some((ex, ey))) =
                (xy_after(block, "(center "), xy_after(block, "(end "))
            {
                let radius = (ex - cx).hypot(ey - cy);
                include(cx - radius, cy - radius);
                include(cx + radius, cy + radius);
            }
        } else if block.starts_with("(fp_poly") {
            for (x, y) in all_xy(block) {
                include(x, y);
            }
        } else if block.starts_with("(fp_arc") {
            for (x, y) in arc_extent_points(block) {
                include(x, y);
            }
        } else {
            for key in ["(start ", "(end "] {
                if let Some((x, y)) = xy_after(block, key) {
                    include(x, y);
                }
            }
        }
    }
    extent
}

/// The points that bound a courtyard arc: its end points, and every place the
/// arc crosses an axis-aligned extreme of its circle that lies on the arc.
/// Sampling the start, middle and end alone misses an extreme between them (an
/// arc from -45 to 135 degrees reaches the circle's far x and far y).
///
/// A three-point arc (`start`, `mid`, `end`, all on the circle) is solved for
/// its circle and sweep. The older form (`start` is the centre, `end` a point on
/// the circle, `angle` the sweep) is bounded by its whole circle, which only
/// ever errs larger, and so does an arc whose three points are in a line.
fn arc_extent_points(block: &str) -> Vec<(f64, f64)> {
    use std::f64::consts::{FRAC_PI_2, TAU};
    let start = xy_after(block, "(start ");
    let mid = xy_after(block, "(mid ");
    let end = xy_after(block, "(end ");
    let (Some(from), Some(over), Some(to)) = (start, mid, end) else {
        // Centre, end point and sweep: bound the whole circle.
        return match (start, end) {
            (Some((cx, cy)), Some((ex, ey))) => {
                let radius = (ex - cx).hypot(ey - cy);
                vec![
                    (cx - radius, cy - radius),
                    (cx + radius, cy + radius),
                    (ex, ey),
                ]
            }
            _ => start.into_iter().chain(mid).chain(end).collect(),
        };
    };
    let square = |p: (f64, f64)| p.0 * p.0 + p.1 * p.1;
    let denominator =
        2.0 * (from.0 * (over.1 - to.1) + over.0 * (to.1 - from.1) + to.0 * (from.1 - over.1));
    if denominator.abs() < 1e-9 {
        return vec![from, over, to];
    }
    let centre = (
        (square(from) * (over.1 - to.1)
            + square(over) * (to.1 - from.1)
            + square(to) * (from.1 - over.1))
            / denominator,
        (square(from) * (to.0 - over.0)
            + square(over) * (from.0 - to.0)
            + square(to) * (over.0 - from.0))
            / denominator,
    );
    let radius = (from.0 - centre.0).hypot(from.1 - centre.1);
    let angle = |p: (f64, f64)| (p.1 - centre.1).atan2(p.0 - centre.0);
    let turn = |first: f64, second: f64| (second - first).rem_euclid(TAU);
    let start_angle = angle(from);
    let (to_mid, to_end) = (turn(start_angle, angle(over)), turn(start_angle, angle(to)));
    // Counter-clockwise when the middle comes before the end going that way.
    let counter_clockwise = to_mid < to_end;
    let mut points = vec![from, over, to];
    for quarter in 0..4 {
        let at = f64::from(quarter) * FRAC_PI_2;
        let on_arc = if counter_clockwise {
            turn(start_angle, at) <= to_end
        } else {
            turn(at, start_angle) <= TAU - to_end
        };
        if on_arc {
            points.push((centre.0 + radius * at.cos(), centre.1 + radius * at.sin()));
        }
    }
    points
}

/// Half of a pad's width and height in the footprint's own axes, with the pad's
/// angle (`(at x y angle)`) applied: a 0.5 x 2.0 mm pad turned a quarter is
/// 2.0 x 0.5 mm. A circular pad looks the same turned any way.
fn rotated_half_extent(pad_block: &str, size_mm: (f64, f64)) -> (f64, f64) {
    let (half_w, half_h) = (size_mm.0 / 2.0, size_mm.1 / 2.0);
    let round = pad_block
        .split_whitespace()
        .take(4)
        .any(|token| token == "circle");
    let angle = pad_angle_deg(pad_block);
    if round || angle.abs() < 1e-9 {
        return (half_w, half_h);
    }
    let (sin, cos) = angle.to_radians().sin_cos();
    (
        half_w * cos.abs() + half_h * sin.abs(),
        half_w * sin.abs() + half_h * cos.abs(),
    )
}

/// The angle of a pad in degrees: the third number of its `(at x y angle)`, or
/// zero when it has none.
fn pad_angle_deg(pad_block: &str) -> f64 {
    let Some(at) = pad_block.find("(at ") else {
        return 0.0;
    };
    pad_block[at + 4..]
        .split(')')
        .next()
        .and_then(|numbers| numbers.split_whitespace().nth(2))
        .and_then(|angle| angle.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// The size of the box that holds every pad of a footprint file's text, pad
/// copper included, with each pad's rotation applied to its corners. `None`
/// when there is no pad.
#[must_use]
pub fn pads_extent_from_text(text: &str) -> Option<(f64, f64)> {
    pads_rect_from_text(text).map(|(_, _, width, height)| (width, height))
}

/// The pad-copper bounds as `(center_x, center_y, width, height)`, including
/// each pad's rotation and copper size. Unlike a courtyard, this is available
/// on many imported footprints whose embedded definition has no courtyard.
#[must_use]
pub fn pads_rect_from_text(text: &str) -> Option<(f64, f64, f64, f64)> {
    let mut min = (f64::INFINITY, f64::INFINITY);
    let mut max = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    let mut pos = 0;
    let mut any = false;
    while let Some(start) = find_next_block(text, pos, &["(pad "]) {
        let Some(end) = balanced_paren_end(text, start) else {
            break;
        };
        if let Some(pad) = parse_pad(&text[start..end]) {
            let (half_w, half_h) = rotated_half_extent(&text[start..end], pad.size_mm);
            min.0 = min.0.min(pad.center_mm.0 - half_w);
            min.1 = min.1.min(pad.center_mm.1 - half_h);
            max.0 = max.0.max(pad.center_mm.0 + half_w);
            max.1 = max.1.max(pad.center_mm.1 + half_h);
            any = true;
        }
        pos = end;
    }
    any.then_some((
        f64::midpoint(min.0, max.0),
        f64::midpoint(min.1, max.1),
        max.0 - min.0,
        max.1 - min.1,
    ))
}

/// The `footprint_dimensions` (body width and height) of a footprint file's
/// text, in millimetres.
///
/// A registry part declares its body, and the courtyard margin on top of it, so
/// the courtyard is the body plus the margin on each side and the margin is taken
/// off here, not added twice. When the courtyard is missing, or measures to
/// nothing, the pads' extent stands in for the body.
///
/// # Errors
/// Returns why nothing usable could be measured: no courtyard that is larger
/// than its margins and no pad.
pub fn derive_footprint_dimensions_from_text(
    text: &str,
    margin_mm: f64,
) -> Result<(f64, f64), String> {
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    if let Some((x0, y0, x1, y1)) = courtyard_extent_from_text(text) {
        let (width, height) = (x1 - x0 - 2.0 * margin_mm, y1 - y0 - 2.0 * margin_mm);
        if width > 0.0 && height > 0.0 {
            return Ok((round(width), round(height)));
        }
    }
    match pads_extent_from_text(text) {
        Some((width, height)) if width > 0.0 && height > 0.0 => Ok((round(width), round(height))),
        _ => Err("it has no courtyard larger than its margins and no pads to measure".to_string()),
    }
}

/// As [`derive_footprint_dimensions_from_text`], for a footprint in the KiCad
/// library, named `Library:Name`.
///
/// # Errors
/// Returns why the footprint could not be read or measured, in words an author
/// can act on.
pub fn derive_footprint_dimensions(lib_id: &str, margin_mm: f64) -> Result<(f64, f64), String> {
    let text = read_footprint(lib_id).ok_or_else(|| {
        format!(
            "footprint `{lib_id}` could not be read: KiCad's footprint library is not installed here, or it has no footprint of that name (check the spelling)"
        )
    })?;
    derive_footprint_dimensions_from_text(&text, margin_mm)
        .map_err(|why| format!("footprint `{lib_id}`: {why}"))
}

/// Return `(width_mm, height_mm)` of the footprint's courtyard.
pub fn courtyard_bbox(lib_id: &str) -> Option<(f64, f64)> {
    courtyard_rect(lib_id).map(|(_, _, w, h)| (w, h))
}

/// Which copper layers a pad's copper exists on.
///
/// SMD pads name exactly one Cu layer (`F.Cu` or `B.Cu`);
/// through-hole pads use the `*.Cu` wildcard. The router must
/// only treat a pad as a routable endpoint on layers where its
/// copper actually exists — a trace ending on `B.Cu` beneath an
/// F.Cu-only SMD pad is dangling copper, which native KiCad DRC
/// flags as `track_dangling`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PadCopperLayers {
    /// Copper on F.Cu only.
    #[default]
    Front,
    /// Copper on B.Cu only.
    Back,
    /// Copper on both layers (through-hole, or an explicit
    /// `*.Cu` wildcard).
    Both,
    /// No copper layers (e.g. non-plated through hole `np_thru_hole`).
    None,
}

impl PadCopperLayers {
    /// True when the pad has copper on F.Cu.
    #[must_use]
    pub fn includes_front(self) -> bool {
        matches!(self, Self::Front | Self::Both)
    }

    /// True when the pad has copper on B.Cu.
    #[must_use]
    pub fn includes_back(self) -> bool {
        matches!(self, Self::Back | Self::Both)
    }

    /// True when the pad has copper on any layer.
    #[must_use]
    pub fn has_copper(self) -> bool {
        matches!(self, Self::Front | Self::Back | Self::Both)
    }
}

/// A single pad on a footprint. Slice 1C carries the minimum the
/// router needs: pad number (matches `Pin::number` in the
/// registry), centre offset relative to the footprint origin,
/// pad rectangle size, and the copper layer set. The mask fields carry
/// what the DFM and native DRC rules need to reconstruct the pad's
/// solder-mask opening.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pad {
    pub number: String,
    /// Centre offset from the footprint origin, in millimetres.
    pub center_mm: (f64, f64),
    /// Pad rectangle size in millimetres.
    pub size_mm: (f64, f64),
    /// Drill size in millimetres, including oval drills.
    pub drill_mm: Option<(f64, f64)>,
    /// Copper layers this pad exists on.
    pub copper_layers: PadCopperLayers,
    /// True when this pad is a non-plated through hole (NPTH mechanical mounting hole).
    pub is_npth: bool,
    /// A drilled, plated barrel joins copper across the stack.
    pub is_plated_through: bool,
    /// True when the copper is a circle (`circle`, or an `oval` as wide as it is
    /// tall), so its edge is `size_mm.0 / 2` from the centre in every
    /// direction. A ball-grid ball is one; judging it as its bounding square
    /// puts its corner 0.07 mm closer to a dog-bone via than the copper is.
    pub round: bool,
    /// KiCad pad shape token (`rect`, `roundrect`, `circle`, `oval`, ...).
    pub shape: String,
    /// `roundrect_rratio`: corner radius as a share of the shorter side.
    pub corner_ratio: f64,
    /// Pad orientation in the footprint frame, degrees.
    pub angle_deg: f64,
    /// Whether the pad's layers carry a front solder-mask opening.
    pub mask_front: bool,
    /// Whether the pad's layers carry a back solder-mask opening.
    pub mask_back: bool,
    /// The footprint's `solder_mask_margin` plus the pad's own, in millimetres.
    pub solder_mask_margin_mm: f64,
}

impl Pad {
    /// A conservative, axis-aligned rectangle inside this pad, in millimetres.
    /// [`Self::size_mm`] is the pad's library size before its own angle. A
    /// quarter-turn rectangular pad swaps its dimensions. For a circular pad
    /// or any other angle, the returned square is inscribed in the pad's
    /// centred circle of radius half its shorter dimension. Its corners are
    /// therefore inside the pad at every angle; using the full bounding box
    /// here could admit a via hole outside a rotated pad.
    #[must_use]
    pub fn upright_size_mm(&self) -> (f64, f64) {
        let turn = self.angle_deg.rem_euclid(180.0);
        if self.round {
            let side = self.size_mm.0.min(self.size_mm.1) / std::f64::consts::SQRT_2;
            (side, side)
        } else if turn < 1e-6 || turn > 180.0 - 1e-6 {
            self.size_mm
        } else if (turn - 90.0).abs() < 1e-6 {
            (self.size_mm.1, self.size_mm.0)
        } else {
            let side = self.size_mm.0.min(self.size_mm.1) / std::f64::consts::SQRT_2;
            (side, side)
        }
    }
}

/// A parsed footprint.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Footprint {
    pub lib_id: String,
    pub pads: Vec<Pad>,
}

/// Parse all pads in a footprint file. Returns `None`
/// if the footprint file can't be located. Pads appear in the
/// order they're listed in the `.kicad_mod` file (matches the
/// datasheet pin order in KiCad's curated libraries).
pub fn pads(lib_id: &str) -> Option<Vec<Pad>> {
    held(
        lib_id,
        |held| &mut held.pads,
        || cached(lib_id, |entry| &mut entry.pads, parse_pads),
    )
}

fn parse_pads(text: &str) -> Option<Vec<Pad>> {
    let mut out = Vec::new();
    let mut pad_ranges = Vec::new();
    let mut pos = 0;
    while let Some(block_start) = find_next_block(text, pos, &["(pad "]) {
        let Some(block_end) = balanced_paren_end(text, block_start) else {
            break;
        };
        pad_ranges.push((block_start, block_end));
        let block = &text[block_start..block_end];
        if let Some(pad) = parse_pad(block) {
            out.push(pad);
        }
        pos = block_end;
    }
    if out.is_empty() {
        return None;
    }
    // KiCad puts the footprint-wide mask expansion at footprint level; the
    // DFM rule sums it with the pad's own, so every pad carries the sum.
    let mut footprint_margin = 0.0;
    let mut search = 0;
    while let Some(idx) = find_next_block(text, search, &["(solder_mask_margin "]) {
        if !pad_ranges
            .iter()
            .any(|&(start, end)| start <= idx && idx < end)
        {
            footprint_margin = value_after(&text[idx..], "(solder_mask_margin ").unwrap_or(0.0);
            break;
        }
        search = idx + 1;
    }
    if footprint_margin != 0.0 {
        for pad in &mut out {
            pad.solder_mask_margin_mm += footprint_margin;
        }
    }
    Some(out)
}

/// R15.9: the deduplicated ids of every board part that would export with a
/// synthesized bounding-box footprint, whose pad geometry is a guess: parts
/// with no `kicad_footprint` at all, or whose referenced footprint cannot be
/// resolved to real pad geometry on disk. Both the CLI export and the MCP
/// `synth_export` gate on this, so they cannot disagree about a board.
#[must_use]
pub fn parts_without_real_footprint(board: &synth_ir::Board) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut missing = Vec::new();
    for component in &board.components {
        let Some(part) = component.part.as_ref() else {
            continue;
        };
        if !seen.insert(part.id.as_str().to_string()) {
            continue;
        }
        let resolves = part
            .kicad_footprint
            .as_deref()
            .is_some_and(footprint_available);
        if !resolves {
            missing.push(part.id.as_str().to_string());
        }
    }
    missing
}

fn parse_pad(block: &str) -> Option<Pad> {
    // Pad header: `(pad "<number>" <type> <shape>`. Pull the
    // quoted number first.
    let after_pad = block.strip_prefix("(pad ")?;
    let after_open_quote = after_pad.strip_prefix('"')?;
    let close = after_open_quote.find('"')?;
    let number = after_open_quote[..close].to_string();

    // Pad type is the token between the number and the shape:
    // `smd`, `thru_hole`, `np_thru_hole`, or `connect`.
    let after_number = &after_open_quote[close + 1..];
    let pad_type = after_number
        .split(|c: char| c.is_ascii_whitespace())
        .find(|t| !t.is_empty())
        .unwrap_or("");

    let is_npth = pad_type.contains("np_thru_hole");
    let shape = after_number
        .split(|c: char| c.is_ascii_whitespace())
        .filter(|t| !t.is_empty())
        .nth(1)
        .unwrap_or("");
    let copper_layers = parse_copper_layers(block, pad_type);

    // Stencil paste-only apertures (no copper, not NPTH) are not electrical or physical pads.
    if !is_npth && !copper_layers.has_copper() {
        return None;
    }

    let center = xy_after(block, "(at ").unwrap_or((0.0, 0.0));
    let size = xy_after(block, "(size ").unwrap_or((0.0, 0.0));
    let drill = drill_after(block);
    let round = shape == "circle" || (shape == "oval" && (size.0 - size.1).abs() < 1e-9);
    let (mask_front, mask_back) = parse_mask_layers(block);
    let corner_ratio = if shape == "roundrect" {
        value_after(block, "(roundrect_rratio ").unwrap_or(0.25)
    } else {
        0.0
    };
    Some(Pad {
        number,
        center_mm: center,
        size_mm: size,
        drill_mm: drill,
        copper_layers,
        is_npth,
        is_plated_through: pad_type == "thru_hole" && block.contains("(drill "),
        round,
        shape: shape.to_string(),
        corner_ratio,
        angle_deg: pad_angle_deg(block),
        mask_front,
        mask_back,
        solder_mask_margin_mm: value_after(block, "(solder_mask_margin ").unwrap_or(0.0),
    })
}

/// The sides of a pad block that carry solder-mask openings.
fn parse_mask_layers(block: &str) -> (bool, bool) {
    let Some(field) = layers_field(block) else {
        return (false, false);
    };
    (
        field.contains("\"F.Mask\"") || field.contains("\"*.Mask\""),
        field.contains("\"B.Mask\"") || field.contains("\"*.Mask\""),
    )
}

fn layers_field(block: &str) -> Option<&str> {
    let layers_idx = block.find("(layers ")?;
    let after = &block[layers_idx..];
    let close = after.find(')').unwrap_or(after.len());
    Some(&after[..close])
}

/// The first numeric value after `key` in `text`.
fn value_after(text: &str, key: &str) -> Option<f64> {
    let idx = text.find(key)?;
    text[idx + key.len()..]
        .split_whitespace()
        .next()?
        .trim_end_matches(')')
        .parse::<f64>()
        .ok()
}

/// The pad drill width/height from `(drill D)` or `(drill oval W H)`.
fn drill_after(text: &str) -> Option<(f64, f64)> {
    let start = text.find("(drill ")? + "(drill ".len();
    let end = text[start..].find(')')? + start;
    let mut values = text[start..end]
        .split_whitespace()
        .filter_map(|token| token.parse::<f64>().ok());
    let first = values.next()?;
    Some((first, values.next().unwrap_or(first)))
}

/// Derive the copper layer set from a pad block's `(layers ...)`
/// field. Through-hole pads default to both layers; everything
/// else defaults to F.Cu when the field is missing (rare in the
/// curated libraries).
fn parse_copper_layers(block: &str, pad_type: &str) -> PadCopperLayers {
    if pad_type.contains("np_thru_hole") {
        return PadCopperLayers::None;
    }
    let Some(layers_idx) = block.find("(layers ") else {
        return if pad_type.contains("thru_hole") {
            PadCopperLayers::Both
        } else {
            PadCopperLayers::Front
        };
    };
    let after = &block[layers_idx..];
    let close = after.find(')').unwrap_or(after.len());
    let field = &after[..close];
    let front = field.contains("\"F.Cu\"") || field.contains("\"*.Cu\"");
    let back = field.contains("\"B.Cu\"") || field.contains("\"*.Cu\"");
    match (front, back) {
        (true, true) => PadCopperLayers::Both,
        (true, false) => PadCopperLayers::Front,
        (false, true) => PadCopperLayers::Back,
        // No Cu layer named at all (e.g. paste-only, npth, or a malformed
        // block): fall back to the pad-type heuristic.
        (false, false) => {
            if pad_type.contains("thru_hole") {
                PadCopperLayers::Both
            } else {
                PadCopperLayers::None
            }
        }
    }
}

/// Find the byte offset of the next occurrence of any of the
/// given prefixes in `text` starting at `from`. None when no
/// prefix is found.
///
/// One pass over the text: the prefixes share their opening (`(fp_`, `(pad `),
/// so each place that opening occurs is tried against all of them. Searching
/// for each prefix on its own reads the rest of the file once for every
/// prefix the footprint does not use, at every block: a logo of eighteen
/// thousand polygons took minutes.
fn find_next_block(text: &str, from: usize, prefixes: &[&str]) -> Option<usize> {
    let first = prefixes.first()?;
    let shared = prefixes.iter().fold(first.len(), |shared, prefix| {
        first
            .bytes()
            .zip(prefix.bytes())
            .take(shared)
            .take_while(|(a, b)| a == b)
            .count()
    });
    // Prefixes are ASCII s-expression heads, so any byte count is a boundary.
    let opening = &first[..shared.max(1).min(first.len())];
    text[from..]
        .match_indices(opening)
        .map(|(idx, _)| from + idx)
        .find(|&at| prefixes.iter().any(|prefix| text[at..].starts_with(prefix)))
}

/// Given a byte offset pointing at an opening `(`, return the
/// offset *one past* the matching close paren.
fn balanced_paren_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if start >= bytes.len() || bytes[start] != b'(' {
        return None;
    }
    let mut depth = 0_i32;
    for (i, b) in bytes.iter().enumerate().skip(start) {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// True when `block` contains `(layer "<target>")`.
fn block_contains_layer(block: &str, target: &str) -> bool {
    let needle = format!("(layer \"{target}\")");
    block.contains(&needle)
}

/// Parse the first `<key>X Y ...)` after `key` and return `(X, Y)`.
fn xy_after(text: &str, key: &str) -> Option<(f64, f64)> {
    let idx = text.find(key)?;
    let after = &text[idx + key.len()..];
    let mut tokens = after.split_whitespace();
    let x = tokens.next()?.parse::<f64>().ok()?;
    let y_token = tokens.next()?.trim_end_matches(')');
    let y = y_token.parse::<f64>().ok()?;
    Some((x, y))
}

/// Synthesize a preview pad layout when the part's KiCad footprint
/// is absent or its library is unavailable.
///
/// This is the geometry the exporter emits when it can't reference a
/// real `.kicad_mod` (e.g. a brand-new module like the ESP32-C61-MINI-1
/// that has no official KiCad library yet), and — crucially — the
/// **same** geometry the router stamps when `pads()` returns `None`.
/// Keeping both sides in lock-step means the exported copper lands
/// exactly where the maze router planned traces, so the part connects
/// instead of leaving dangling/via-dangling copper.
/// Returns `None` when no safe synthesized layout fits the declared body.
///
/// Pads are laid out in two columns (left/right) straddling the part's
/// `footprint_dimensions` rectangle, one pad per IR pin, named by the
/// pin's `number` so the net assignment lookup matches the schematic.
/// Fit copper inside the body and leave space between pads. Only an
/// actual footprint can establish the package land pattern.
pub fn synth_part_pads(part: &synth_registry::Part) -> Option<Vec<Pad>> {
    if part.pins.is_empty() {
        return None;
    }
    let (w_mm, h_mm) = part.footprint_dimensions.as_ref().map_or_else(
        || default_synth_dims(part.pins.len()),
        |d| (d.width_mm, d.height_mm),
    );
    let n = part.pins.len();
    let left = n.div_ceil(2);
    let right = n - left;
    // Keep the usual 0.6 x 0.45 mm pads wherever they fit. In narrow
    // packages the old fixed inset put both columns at the origin.
    let gap = 0.2_f64.min(w_mm / 3.0);
    let (pad_w, offset) = if right == 0 {
        (0.6_f64.min(w_mm), (w_mm / 2.0 - 0.9).max(0.0))
    } else {
        let width = 0.6_f64.min((w_mm - gap) / 2.0);
        (width, (w_mm / 2.0 - 0.9).max(f64::midpoint(width, gap)))
    };
    let pitch_l = if left > 1 {
        h_mm / (left as f64 + 1.0)
    } else {
        0.0
    };
    let pitch_r = if right > 1 {
        h_mm / (right as f64 + 1.0)
    } else {
        0.0
    };
    // The longer column has the tightest pitch. Reserve up to 0.2 mm
    // between rows, leaving at least half the pitch for copper.
    let pad_h = if left > 1 {
        0.45_f64.min(pitch_l - 0.2_f64.min(pitch_l / 2.0))
    } else {
        0.45_f64.min(h_mm)
    };
    // Two columns of a many-pin part come closer together than any board
    // allows, and no router can then reach the pads. Use all four sides, or
    // the whole body, as the package itself would. If neither layout fits,
    // omit the guessed pads rather than returning the too-tight two-column
    // layout below.
    if left > 1 && pitch_l - pad_h < MIN_SYNTH_GAP_MM {
        let spread = ring_pads(w_mm, h_mm, n).or_else(|| grid_pads(w_mm, h_mm, n))?;
        return Some(
            part.pins
                .iter()
                .zip(spread)
                .map(|(pin, (center_mm, size_mm))| synth_pad(&pin.number.0, center_mm, size_mm))
                .collect(),
        );
    }
    let mut pads = Vec::with_capacity(n);
    for (i, pin) in part.pins.iter().enumerate() {
        let (x, y) = if i < left {
            let y = if left > 1 {
                -h_mm / 2.0 + (i as f64 + 1.0) * pitch_l
            } else {
                0.0
            };
            (-offset, y)
        } else {
            let j = i - left;
            let y = if right > 1 {
                -h_mm / 2.0 + (j as f64 + 1.0) * pitch_r
            } else {
                0.0
            };
            (offset, y)
        };
        pads.push(synth_pad(&pin.number.0, (x, y), (pad_w, pad_h)));
    }
    Some(pads)
}

/// The least space between two synthesized pads. Below it the two-column
/// layout gives way to one that uses more of the body.
const MIN_SYNTH_GAP_MM: f64 = 0.15;
/// The space the wider layouts leave between pads, and their least copper.
const SYNTH_GAP_MM: f64 = 0.2;
const SYNTH_COPPER_MM: f64 = 0.2;

type PadPlace = ((f64, f64), (f64, f64));

fn synth_pad(number: &str, center_mm: (f64, f64), size_mm: (f64, f64)) -> Pad {
    Pad {
        number: number.to_string(),
        center_mm,
        size_mm,
        drill_mm: None,
        copper_layers: PadCopperLayers::Front,
        is_npth: false,
        is_plated_through: false,
        round: false,
        shape: "rect".to_string(),
        corner_ratio: 0.0,
        angle_deg: 0.0,
        mask_front: true,
        mask_back: false,
        solder_mask_margin_mm: 0.0,
    }
}

/// Pads along all four sides, counter-clockwise from the top left as a
/// quad package numbers them, with the corners left free. `None` when the
/// sides are too short for the count.
fn ring_pads(w_mm: f64, h_mm: f64, n: usize) -> Option<Vec<PadPlace>> {
    let long = 0.6_f64.min(w_mm.min(h_mm) / 4.0);
    // A run between two corners, each a pad's length and a gap wide.
    let corner = long + SYNTH_GAP_MM;
    let (run_x, run_y) = (w_mm - 2.0 * corner, h_mm - 2.0 * corner);
    if run_x <= 0.0 || run_y <= 0.0 {
        return None;
    }
    // Share the pins by the length of each side: left, bottom, right, top.
    let around = 2.0 * (run_x + run_y);
    let on_y = ((n as f64 * run_y / around).ceil() as usize).min(n.div_ceil(2));
    let rest = n - (2 * on_y).min(n);
    let counts = [
        on_y.min(n),
        rest.div_ceil(2),
        on_y.min(n - on_y.min(n)),
        rest / 2,
    ];
    let pitch = |run: f64, count: usize| run / count.max(1) as f64;
    let tightest = counts
        .iter()
        .zip([run_y, run_x, run_y, run_x])
        .filter(|(count, _)| **count > 0)
        .map(|(count, run)| pitch(run, *count))
        .fold(f64::INFINITY, f64::min);
    if tightest < SYNTH_GAP_MM + SYNTH_COPPER_MM {
        return None;
    }
    let short = 0.45_f64.min(tightest - SYNTH_GAP_MM);
    let (edge_x, edge_y) = (w_mm / 2.0 - long / 2.0, h_mm / 2.0 - long / 2.0);
    let mut places = Vec::with_capacity(n);
    for (side, &count) in counts.iter().enumerate() {
        let run = if side % 2 == 0 { run_y } else { run_x };
        let step = pitch(run, count);
        for i in 0..count {
            let along = -run / 2.0 + (i as f64 + 0.5) * step;
            places.push(match side {
                0 => ((-edge_x, along), (long, short)),
                1 => ((along, edge_y), (short, long)),
                2 => ((edge_x, -along), (long, short)),
                _ => ((-along, -edge_y), (short, long)),
            });
        }
    }
    Some(places)
}

/// Square pads in rows across the whole body, as under a ball grid. `None`
/// when even that leaves too little copper.
fn grid_pads(w_mm: f64, h_mm: f64, n: usize) -> Option<Vec<PadPlace>> {
    let least = SYNTH_GAP_MM + SYNTH_COPPER_MM;
    let mut columns = ((n as f64 * w_mm / h_mm).sqrt().ceil() as usize).max(1);
    while columns > 1 && w_mm / (columns as f64) < least {
        columns -= 1;
    }
    let rows = n.div_ceil(columns);
    let (step_x, step_y) = (w_mm / columns as f64, h_mm / rows as f64);
    if step_x.min(step_y) < least {
        return None;
    }
    let side = 0.45_f64.min(step_x.min(step_y) - SYNTH_GAP_MM);
    Some(
        (0..n)
            .map(|i| {
                let (column, row) = (i % columns, i / columns);
                (
                    (
                        -w_mm / 2.0 + (column as f64 + 0.5) * step_x,
                        -h_mm / 2.0 + (row as f64 + 0.5) * step_y,
                    ),
                    (side, side),
                )
            })
            .collect(),
    )
}

/// Default body size for a part with no explicit `footprint_dimensions`:
/// tiny for 2-pin passives, small for up to 8 pins, otherwise a tall
/// dual-column strip (matches the heuristic in `pcb.rs`).
fn default_synth_dims(pin_count: usize) -> (f64, f64) {
    if pin_count <= 2 {
        (2.0, 2.0)
    } else if pin_count <= 8 {
        (3.0, 3.0)
    } else {
        (7.62, 36.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_registry_part_footprints_are_discovered() {
        let registry = tempfile::tempdir().unwrap();
        let library = registry
            .path()
            .join("prototype/parts/footprints/DesktopProto.pretty");
        std::fs::create_dir_all(&library).unwrap();

        let root = platform_part_footprint_root(registry.path()).unwrap();
        assert_eq!(root, registry.path().join("prototype/parts/footprints"));
        let libs = user_footprint_libs_from_roots(&[root]);
        assert_eq!(libs, vec![("DesktopProto".to_string(), library)]);
    }
    #[test]
    fn the_model_directory_is_the_named_one_or_the_one_beside_the_footprints() {
        let roots = [PathBuf::from("/opt/kicad/footprints")];
        let named =
            |name: &str| (name == "KICAD10_3DMODEL_DIR").then(|| std::ffi::OsString::from("/m"));
        assert_eq!(
            model_dir_from(named, |_| None, |_| true, &roots),
            PathBuf::from("/m")
        );
        assert_eq!(
            model_dir_from(|_| None, |_| None, |_| true, &roots),
            PathBuf::from("/opt/kicad/3dmodels")
        );
        assert_eq!(
            model_dir_from(|_| None, |_| None, |_| false, &roots),
            PathBuf::from("/usr/share/kicad/3dmodels")
        );
    }

    #[test]
    fn configured_kicad_model_directory_is_used_without_an_environment_variable() {
        let config = tempfile::tempdir().unwrap();
        let models = tempfile::tempdir().unwrap();
        let version = config.path().join("10.0");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(
            version.join("kicad_common.json"),
            serde_json::json!({"environment": {"vars": {
                "KICAD10_3DMODEL_DIR": models.path().to_string_lossy()
            }}})
            .to_string(),
        )
        .unwrap();
        let configured = configured_model_dirs(Some(config.path()));
        let roots = [PathBuf::from("/opt/kicad/footprints")];
        assert_eq!(
            model_dir_from(
                |_| None,
                |name| configured
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone()),
                Path::is_dir,
                &roots,
            ),
            models.path()
        );

        let override_dir = tempfile::tempdir().unwrap();
        assert_eq!(
            model_dir_from(
                |name| (name == "KICAD10_3DMODEL_DIR")
                    .then(|| override_dir.path().as_os_str().to_owned()),
                |name| configured
                    .iter()
                    .find(|(key, _)| key == name)
                    .map(|(_, value)| value.clone()),
                Path::is_dir,
                &roots,
            ),
            override_dir.path()
        );
    }

    #[test]
    fn a_model_path_keeps_a_variable_and_names_no_directory_of_this_machine() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Old.pretty");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            lib.join("Part.kicad_mod"),
            "(footprint \"Part\" (layer \"F.Cu\") (model \"${KICAD6_3DMODEL_DIR}/Old.3dshapes/Part.wrl\"))",
        )
        .unwrap();
        register_user_footprint_dir(dir.path().to_path_buf());
        let body = inline_body("Old:Part").unwrap();
        assert!(
            body.contains("(model \"${KICAD10_3DMODEL_DIR}/Old.3dshapes/Part.wrl\""),
            "{body}"
        );
        assert!(!body.contains("/usr/share"), "{body}");
    }

    /// A footprint taken from a board an older KiCad wrote carries the name,
    /// value and schematic link of the one part it was read from. Placed for
    /// another part it must carry none of them: KiCad reads the old name
    /// text as the part's name, and a board had 69 resistors called R41.
    #[test]
    fn an_older_footprint_does_not_bring_the_name_of_the_part_it_came_from() {
        let body = r#"
    (tstamp 00000000-0000-0000-0000-00005afbf58a)
    (tedit 5B301BBD)
    (path "/00000000-0000-0000-0000-000058d6547c/00000000-0000-0000-0000-0000591e1845")
    (attr smd)
    (fp_text reference "R41" (at 0 1.5) (layer "F.SilkS"))
    (fp_text value "549" (at 0 -1.5) (layer "F.Fab") hide)
    (fp_text user "${REFERENCE}" (at 0 0) (layer "F.Fab"))
    (pad "1" smd rect (at -0.8 0) (size 0.9 0.95) (layers "F.Cu" "F.Paste" "F.Mask"))
"#;
        let kept = filter_overrides(body);
        for gone in ["R41", "549", "tstamp", "tedit", "(path"] {
            assert!(!kept.contains(gone), "{gone} survived: {kept}");
        }
        for stays in ["(attr smd)", "${REFERENCE}", "(pad \"1\""] {
            assert!(kept.contains(stays), "{stays} was dropped: {kept}");
        }
    }

    /// The nearest of several heads, whichever is listed first, and none
    /// when the text has none of them.
    #[test]
    fn find_next_block_takes_the_nearest_of_its_prefixes() {
        let text = "(footprint (fp_text x) (fp_poly a) (fp_line b) (pad 1))";
        let shapes = ["(fp_rect", "(fp_line", "(fp_arc", "(fp_circle", "(fp_poly"];
        assert_eq!(find_next_block(text, 0, &shapes), text.find("(fp_poly"));
        let after = text.find("(fp_poly").unwrap() + 1;
        assert_eq!(find_next_block(text, after, &shapes), text.find("(fp_line"));
        assert_eq!(find_next_block(text, 0, &["(pad "]), text.find("(pad "));
        assert_eq!(find_next_block(text, 0, &["(fp_circle", "(zone"]), None);
        assert_eq!(find_next_block(text, text.len(), &shapes), None);
    }

    /// A logo drawn as tens of thousands of polygons is read in one pass.
    #[test]
    fn a_footprint_of_many_polygons_is_read_quickly() {
        let polygon =
            "(fp_poly (pts (xy 0 0) (xy 1 0) (xy 1 1)) (layer \"F.SilkS\") (width 0.01))\n";
        let mut text = String::from("(footprint \"logo\"\n");
        for _ in 0..40_000 {
            text.push_str(polygon);
        }
        text.push_str("(fp_rect (start -1 -2) (end 3 4) (layer \"F.CrtYd\") (width 0.05)))");
        let started = std::time::Instant::now();
        assert_eq!(
            courtyard_extent_from_text(&text),
            Some((-1.0, -2.0, 3.0, 4.0))
        );
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn the_latest_imported_footprint_directory_takes_precedence() {
        let first = PathBuf::from("/tmp/first-board/footprints");
        let second = PathBuf::from("/tmp/second-board/footprints");
        let mut roots = Vec::new();

        prioritize_user_footprint_root(&mut roots, first.clone());
        prioritize_user_footprint_root(&mut roots, second.clone());
        assert_eq!(roots, vec![second.clone(), first.clone()]);

        prioritize_user_footprint_root(&mut roots, first.clone());
        assert_eq!(roots, vec![first, second]);
    }

    #[test]
    fn footprints_are_found_by_kicads_own_variable_and_in_a_flatpak() {
        let flatpak = PathBuf::from(
            "/home/u/.local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad/footprints",
        );
        let var = |name: &str| match name {
            "HOME" => Some("/home/u".into()),
            "KICAD10_FOOTPRINT_DIR" => Some("/opt/kicad/footprints".into()),
            "KICAD_FOOTPRINT_DIR" => Some("/gone".into()),
            _ => None,
        };
        let roots = footprint_roots_from(var, |dir| dir != Path::new("/gone"));
        assert_eq!(roots[0], PathBuf::from("/opt/kicad/footprints"));
        assert_eq!(roots[1], PathBuf::from("/usr/share/kicad/footprints"));
        assert!(roots.contains(&flatpak));
        // Synth's own variable wins when its directory exists.
        let roots = footprint_roots_from(var, |_| true);
        assert_eq!(roots[0], PathBuf::from("/gone"));
        assert!(footprint_roots_from(|_| None, |_| false).is_empty());
    }

    #[test]
    fn fallback_pads_stay_separate_on_dense_and_narrow_bodies() {
        // The env_logger MCU and sensor, a narrow passive, an odd pin count,
        // the 61 pins of an RP2350 on four sides and 300 pins in a grid.
        for (width, height, count) in [
            (9.8, 9.8, 48),
            (2.5, 2.5, 8),
            (1.0, 0.5, 2),
            (3.0, 1.8, 7),
            (7.75, 7.75, 61),
            (7.75, 7.75, 100),
            (10.0, 10.0, 300),
        ] {
            use std::fmt::Write as _;
            let mut source = format!(
                r#"id = "test_ic"
kind = "ic"
[footprint_dimensions]
width_mm = {width}
height_mm = {height}
"#
            );
            for i in 1..=count {
                writeln!(
                    source,
                    r#"[[pins]]
name = "p{i}"
number = "{i}"
electrical_type = "passive""#
                )
                .unwrap();
            }
            let registry =
                synth_registry::load_from_strs(&[("test_ic.synth.toml", &source)]).unwrap();
            let pads = synth_part_pads(registry.lookup("test_ic").unwrap()).unwrap();
            assert_eq!(pads.len(), count);
            for (i, pad) in pads.iter().enumerate() {
                let (x, y) = pad.center_mm;
                let (w, h) = pad.size_mm;
                assert_eq!(pad.number, (i + 1).to_string());
                assert!(w > 0.0 && h > 0.0);
                assert!(x.abs() + w / 2.0 <= width / 2.0 + 1e-9);
                assert!(y.abs() + h / 2.0 <= height / 2.0 + 1e-9);
                for other in &pads[..i] {
                    let dx = (x - other.center_mm.0).abs() - f64::midpoint(w, other.size_mm.0);
                    let dy = (y - other.center_mm.1).abs() - f64::midpoint(h, other.size_mm.1);
                    assert!(
                        dx.max(dy) >= 0.15,
                        "{width} x {height}, {count} pins: {pad:?} and {other:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn courtyard_bbox_from_fp_rect() {
        let block = r#"(footprint "test"
    (fp_rect
        (start -1.48 -0.73)
        (end 1.48 0.73)
        (stroke (width 0.05) (type solid))
        (fill no)
        (layer "F.CrtYd")
    )
)"#;
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut pos = 0;
        while let Some(start) = find_next_block(block, pos, &["(fp_rect"]) {
            let end = balanced_paren_end(block, start).unwrap();
            let b = &block[start..end];
            if block_contains_layer(b, "F.CrtYd") {
                let (sx, sy) = xy_after(b, "(start ").unwrap();
                let (ex, ey) = xy_after(b, "(end ").unwrap();
                min_x = min_x.min(sx).min(ex);
                max_x = max_x.max(sx).max(ex);
                min_y = min_y.min(sy).min(ey);
                max_y = max_y.max(sy).max(ey);
            }
            pos = end;
        }
        assert!((max_x - min_x - 2.96).abs() < 0.0001);
        assert!((max_y - min_y - 1.46).abs() < 0.0001);
    }

    #[test]
    fn balanced_paren_handles_nested() {
        let s = "((a b) (c (d e)) f)";
        assert_eq!(balanced_paren_end(s, 0), Some(s.len()));
    }

    #[test]
    fn parse_pad_extracts_number_at_size() {
        let block = r#"(pad "1" smd roundrect
    (at -0.825 0)
    (size 0.8 0.95)
    (layers "F.Cu" "F.Mask" "F.Paste")
    (roundrect_rratio 0.25)
)"#;
        let pad = parse_pad(block).unwrap();
        assert_eq!(pad.number, "1");
        assert!((pad.center_mm.0 - -0.825).abs() < 1e-9);
        assert!((pad.center_mm.1).abs() < 1e-9);
        assert_eq!(pad.size_mm, (0.8, 0.95));
        assert_eq!(pad.copper_layers, PadCopperLayers::Front);
        assert_eq!(pad.drill_mm, None);
        assert!(!pad.round, "a rounded rectangle is not a circle");
    }

    #[test]
    fn a_turned_pad_reports_its_size_along_the_footprint_axes() {
        let pad = |at: &str| {
            parse_pad(&format!(
                "(pad \"1\" smd roundrect\n    (at {at})\n    (size 0.3 0.55)\n    \
                 (layers \"F.Cu\" \"F.Mask\" \"F.Paste\")\n)"
            ))
            .unwrap()
        };
        assert_eq!(pad("-0.385 -1").upright_size_mm(), (0.3, 0.55));
        assert_eq!(pad("-0.385 -1 180").upright_size_mm(), (0.3, 0.55));
        // USON-10_2.5x1.0mm_P0.5mm states its pads this way.
        assert_eq!(pad("-0.385 -1 270").upright_size_mm(), (0.55, 0.3));
        assert_eq!(pad("-0.385 -1 90").upright_size_mm(), (0.55, 0.3));
        let inscribed = 0.3 / std::f64::consts::SQRT_2;
        assert_eq!(
            pad("-0.385 -1 45").upright_size_mm(),
            (inscribed, inscribed)
        );
        // The size the library states is kept as it is.
        assert_eq!(pad("-0.385 -1 270").size_mm, (0.3, 0.55));
    }

    #[test]
    fn parse_pad_extracts_round_and_oval_drills() {
        assert_eq!(
            parse_pad(r#"(pad "" np_thru_hole circle (size 4 4) (drill 4))"#)
                .unwrap()
                .drill_mm,
            Some((4.0, 4.0))
        );
        assert_eq!(
            parse_pad(r#"(pad "" np_thru_hole oval (size 3 5) (drill oval 2 4))"#)
                .unwrap()
                .drill_mm,
            Some((2.0, 4.0))
        );
    }

    #[test]
    fn parse_pad_reads_mask_geometry_and_margin() {
        let block = r#"(pad "1" smd roundrect
    (at 1 2 90)
    (size 0.8 0.95)
    (layers "F.Cu" "F.Mask")
    (roundrect_rratio 0.25)
    (solder_mask_margin 0.03)
)"#;
        let pad = parse_pad(block).unwrap();
        assert_eq!(pad.shape, "roundrect");
        assert_eq!(pad.corner_ratio, 0.25);
        assert_eq!(pad.angle_deg, 90.0);
        assert!(pad.mask_front);
        assert!(!pad.mask_back);
        assert!((pad.solder_mask_margin_mm - 0.03).abs() < 1e-9);
    }

    #[test]
    fn a_footprint_mask_margin_adds_to_each_pad_margin() {
        let text = r#"(footprint "MarginPart"
    (layer "F.Cu")
    (solder_mask_margin 0.05)
    (pad "1" smd rect (at 0 0) (size 1 1)
        (layers "F.Cu" "F.Mask") (solder_mask_margin 0.02))
)"#;
        let pads = parse_pads(text).unwrap();
        assert_eq!(pads.len(), 1);
        assert!((pads[0].solder_mask_margin_mm - 0.07).abs() < 1e-9);
    }

    #[test]
    fn a_ball_and_a_square_oval_are_round_and_a_long_oval_is_not() {
        let pad = |shape: &str, size: &str| {
            parse_pad(&format!(
                "(pad \"A1\" smd {shape} (at 0 0) (size {size}) (layers \"F.Cu\"))"
            ))
            .unwrap()
        };
        assert!(pad("circle", "0.35 0.35").round);
        assert!(pad("oval", "1.7 1.7").round);
        assert!(!pad("oval", "1.7 1.0").round);
        assert!(!pad("rect", "0.35 0.35").round);
    }

    const CACHE_FOOTPRINT: &str = r#"(footprint "CachePart"
    (fp_rect
        (start -1 -0.5)
        (end 1 0.5)
        (stroke (width 0.05) (type solid))
        (fill no)
        (layer "F.CrtYd")
    )
    (pad "1" smd roundrect
        (at 0 0)
        (size 1 1)
        (layers "F.Cu" "F.Mask")
    )
)"#;

    /// The second call answers from the process cache: deleting the file
    /// between calls is invisible, which it could not be if the call read it.
    #[test]
    fn a_bundled_footprint_is_read_once() {
        if std::env::var_os("SYNTH_FOOTPRINT_CACHE_CHILD").is_some() {
            let dir = std::env::var_os("KICAD_FOOTPRINT_DIR").expect("bundled dir");
            let path = std::path::PathBuf::from(dir)
                .join("CacheLib.pretty")
                .join("CachePart.kicad_mod");
            let first = courtyard_rect("CacheLib:CachePart").expect("first read");
            let first_pads = pads("CacheLib:CachePart").expect("first pads");
            std::fs::remove_file(&path).expect("delete footprint");
            let second = courtyard_rect("CacheLib:CachePart").expect("cached read");
            let second_pads = pads("CacheLib:CachePart").expect("cached pads");
            assert_eq!(
                first, second,
                "the second courtyard call did not use the cache"
            );
            assert_eq!(
                first_pads, second_pads,
                "the second pads call did not use the cache"
            );
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let lib = dir.path().join("CacheLib.pretty");
        std::fs::create_dir(&lib).expect("library dir");
        std::fs::write(lib.join("CachePart.kicad_mod"), CACHE_FOOTPRINT).expect("footprint");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "kicad_footprint_loader::tests::a_bundled_footprint_is_read_once",
                "--nocapture",
            ])
            .env("SYNTH_FOOTPRINT_CACHE_CHILD", "1")
            .env("KICAD_FOOTPRINT_DIR", dir.path())
            .env_remove("SYNTH_USER_FOOTPRINT_DIR")
            .output()
            .expect("child test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "child did not run exactly the cache test:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A read failure is not cached: a footprint that appears after a failed
    /// call is read on the next one.
    #[test]
    fn a_missing_footprint_is_retried() {
        if std::env::var_os("SYNTH_FOOTPRINT_CACHE_CHILD").is_some() {
            let dir = std::env::var_os("KICAD_FOOTPRINT_DIR").expect("bundled dir");
            let path = std::path::PathBuf::from(dir)
                .join("CacheLib.pretty")
                .join("CachePart.kicad_mod");
            assert!(
                courtyard_rect("CacheLib:CachePart").is_none(),
                "the missing file answered"
            );
            std::fs::write(&path, CACHE_FOOTPRINT).expect("write footprint");
            let value = courtyard_rect("CacheLib:CachePart").expect("read after creation");
            assert!((value.2 - 2.0).abs() < 1e-9, "width {}", value.2);
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("CacheLib.pretty")).expect("library dir");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "kicad_footprint_loader::tests::a_missing_footprint_is_retried",
                "--nocapture",
            ])
            .env("SYNTH_FOOTPRINT_CACHE_CHILD", "1")
            .env("KICAD_FOOTPRINT_DIR", dir.path())
            .env_remove("SYNTH_USER_FOOTPRINT_DIR")
            .output()
            .expect("child test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "child did not run exactly the cache test:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A placement search holds the footprint answers: it asks millions of
    /// times and must not pay the file system for each. The edit is seen
    /// again once the hold is dropped.
    #[test]
    fn a_hold_answers_from_memory_until_it_is_dropped() {
        let dir = tempfile::tempdir().expect("temp dir");
        let lib = dir.path().join("HoldLib.pretty");
        std::fs::create_dir(&lib).expect("library dir");
        let path = lib.join("HoldPart.kicad_mod");
        std::fs::write(&path, CACHE_FOOTPRINT).expect("footprint");
        register_user_footprint_dir(dir.path().to_path_buf());
        let width = || courtyard_rect("HoldLib:HoldPart").expect("read").2;

        let holding = hold();
        assert!((width() - 2.0).abs() < 1e-9);
        std::fs::write(&path, CACHE_FOOTPRINT.replace("(end 1 0.5)", "(end 2 1.5)"))
            .expect("rewrite footprint");
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("open footprint")
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .expect("bump mtime");
        assert!((width() - 2.0).abs() < 1e-9, "the hold did not hold");
        drop(holding);
        assert!(
            (width() - 3.0).abs() < 1e-9,
            "the edit was not seen after the hold"
        );
    }

    /// A user footprint is keyed by path and mtime: editing it between two
    /// calls in one process is seen, because a stale courtyard would change
    /// the placement.
    #[test]
    fn a_user_footprint_edit_is_seen() {
        if std::env::var_os("SYNTH_FOOTPRINT_CACHE_CHILD").is_some() {
            let dir = std::env::var_os("SYNTH_USER_FOOTPRINT_DIR").expect("user dir");
            let path = std::path::PathBuf::from(dir)
                .join("CacheLib.pretty")
                .join("CachePart.kicad_mod");
            let first = courtyard_rect("CacheLib:CachePart").expect("first read");
            assert!((first.2 - 2.0).abs() < 1e-9, "first width {}", first.2);
            let wider = CACHE_FOOTPRINT.replace("(end 1 0.5)", "(end 2 1.5)");
            std::fs::write(&path, wider).expect("rewrite footprint");
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .expect("open footprint");
            // The write can land in the same mtime tick; move it forward so the
            // test exercises invalidation, not the filesystem's clock.
            file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
                .expect("bump mtime");
            let second = courtyard_rect("CacheLib:CachePart").expect("second read");
            assert!(
                (second.2 - 3.0).abs() < 1e-9,
                "the edit was not seen: width {}",
                second.2
            );
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let lib = dir.path().join("CacheLib.pretty");
        std::fs::create_dir(&lib).expect("library dir");
        std::fs::write(lib.join("CachePart.kicad_mod"), CACHE_FOOTPRINT).expect("footprint");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "kicad_footprint_loader::tests::a_user_footprint_edit_is_seen",
                "--nocapture",
            ])
            .env("SYNTH_FOOTPRINT_CACHE_CHILD", "1")
            .env("SYNTH_USER_FOOTPRINT_DIR", dir.path())
            .env_remove("KICAD_FOOTPRINT_DIR")
            .output()
            .expect("child test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed; 0 failed"),
            "child did not run exactly the cache test:\n{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn parse_pad_detects_copper_layers() {
        let smd_front = r#"(pad "1" smd roundrect
    (at 0 0)
    (size 1 1)
    (layers "F.Cu" "F.Mask" "F.Paste")
)"#;
        let smd_back = r#"(pad "1" smd roundrect
    (at 0 0)
    (size 1 1)
    (layers "B.Cu" "B.Mask" "B.Paste")
)"#;
        let tht = r#"(pad "1" thru_hole circle
    (at 0 0)
    (size 1.5 1.5)
    (drill 0.8)
    (layers "*.Cu" "*.Mask")
)"#;
        let no_layers_field = r#"(pad "1" thru_hole circle
    (at 0 0)
    (size 1.5 1.5)
)"#;
        let no_cu_named = r#"(pad "1" smd rect
    (at 0 0)
    (size 1 1)
    (layers "F.Mask")
)"#;
        assert!(parse_pad(tht).unwrap().is_plated_through);
        assert!(!parse_pad(smd_front).unwrap().is_plated_through);
        assert!(!parse_pad(no_layers_field).unwrap().is_plated_through);
        assert!(
            !parse_pad(&tht.replace("thru_hole", "np_thru_hole"))
                .unwrap()
                .is_plated_through
        );
        assert_eq!(
            parse_pad(smd_front).unwrap().copper_layers,
            PadCopperLayers::Front
        );
        assert_eq!(
            parse_pad(smd_back).unwrap().copper_layers,
            PadCopperLayers::Back
        );
        assert_eq!(parse_pad(tht).unwrap().copper_layers, PadCopperLayers::Both);
        assert_eq!(
            parse_pad(no_layers_field).unwrap().copper_layers,
            PadCopperLayers::Both
        );
        // Paste/mask-only block without copper or NPTH is ignored.
        assert!(parse_pad(no_cu_named).is_none());
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    /// Smoke-test that exercises the real bundled-footprint
    /// reader against KiCad's stock library. Skipped silently
    /// when KiCad isn't installed (CI without bundled
    /// footprints).
    #[test]
    fn courtyard_bbox_matches_known_footprints() {
        let cases = [
            ("Resistor_SMD:R_0603_1608Metric", 2.96, 1.46),
            ("Package_DIP:DIP-28_W7.62mm", 9.73, 36.08),
        ];
        for (lib_id, expected_w, expected_h) in cases {
            let Some((w, h)) = courtyard_bbox(lib_id) else {
                eprintln!("skipping {lib_id}: footprint not installed");
                continue;
            };
            assert!(
                (w - expected_w).abs() < 0.15,
                "{lib_id}: w {w:.3} vs expected {expected_w:.3}"
            );
            assert!(
                (h - expected_h).abs() < 0.15,
                "{lib_id}: h {h:.3} vs expected {expected_h:.3}"
            );
        }
    }
}

#[cfg(test)]
mod courtyard_rect_tests {
    use super::courtyard_rect_from_text;

    /// `MountingHole:MountingHole_2.5mm`, trimmed to the two circles it draws:
    /// the hole on `F.SilkS` and the courtyard on `F.CrtYd`, radius 2.75 mm.
    const MOUNTING_HOLE: &str = r#"
(footprint "MountingHole_2.5mm"
	(fp_circle
		(center 0 0)
		(end 2.5 0)
		(stroke (width 0.15) (type solid))
		(fill no)
		(layer "F.SilkS")
	)
	(fp_circle
		(center 0 0)
		(end 2.75 0)
		(stroke (width 0.05) (type solid))
		(fill no)
		(layer "F.CrtYd")
	)
)
"#;

    /// A rectangular courtyard, which is what most footprints draw.
    const RECT_COURTYARD: &str = r#"
(footprint "R_0603"
	(fp_rect
		(start -1.48 -0.73)
		(end 1.48 0.73)
		(stroke (width 0.05) (type solid))
		(fill no)
		(layer "F.CrtYd")
	)
)
"#;

    /// A footprint with no courtyard at all.
    const NO_COURTYARD: &str = r#"
(footprint "bare"
	(fp_line
		(start -1 -1)
		(end 1 1)
		(stroke (width 0.1) (type solid))
		(layer "F.SilkS")
	)
)
"#;

    /// The courtyard circle is 5.5 mm across, and that is the area a
    /// neighbour has to be packed against. Reading nothing from it — which is
    /// what happened before — left the placer reserving the 2.5 mm hole from
    /// the registry instead, so parts landed 1.5 mm a side too close and
    /// `kicad-cli pcb drc` reported `courtyards_overlap`.
    #[test]
    fn a_circular_courtyard_is_read_as_its_bounding_box() {
        let (cx, cy, w, h) = courtyard_rect_from_text(MOUNTING_HOLE).expect("courtyard");
        assert!(
            (w - 5.5).abs() < 1e-9 && (h - 5.5).abs() < 1e-9,
            "a radius 2.75 mm courtyard is 5.5 mm across, got {w} x {h}"
        );
        assert!(
            cx.abs() < 1e-9 && cy.abs() < 1e-9,
            "centred on the origin, got ({cx}, {cy})"
        );
    }

    /// Only `F.CrtYd` counts: the silkscreen circle in the same footprint is
    /// 5.0 mm across and must not widen the answer.
    #[test]
    fn a_silkscreen_circle_does_not_count_as_courtyard() {
        let (_, _, w, _) = courtyard_rect_from_text(MOUNTING_HOLE).expect("courtyard");
        assert!(
            (w - 5.5).abs() < 1e-9,
            "the F.SilkS circle must be ignored, got {w}"
        );
    }

    /// A rectangle keeps answering the way it always did.
    #[test]
    fn a_rectangular_courtyard_is_unchanged() {
        let (cx, cy, w, h) = courtyard_rect_from_text(RECT_COURTYARD).expect("courtyard");
        assert!(
            (w - 2.96).abs() < 1e-9 && (h - 1.46).abs() < 1e-9,
            "{w} x {h}"
        );
        assert!(cx.abs() < 1e-9 && cy.abs() < 1e-9, "({cx}, {cy})");
    }

    #[test]
    fn a_footprint_with_no_courtyard_still_answers_none() {
        assert!(courtyard_rect_from_text(NO_COURTYARD).is_none());
    }
}
