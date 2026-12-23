// SPDX-License-Identifier: Apache-2.0

//! Deterministic UUID derivation for KiCad entity identity.
//!
//! KiCad assigns a UUID to every persistent entity (sheets, symbol
//! instances, wires). On re-export of unchanged IR we want the same
//! UUIDs to come back so version-control diffs only show real
//! semantic changes.
//!
//! The strategy: a single per-project *namespace* UUID derived from
//! the board name; every entity's UUID is then `uuid::v5(namespace,
//! "<kind>:<name>")`. UUID v5 is SHA-1-based and deterministic for a
//! given (namespace, name) pair.

use uuid::Uuid;

/// Root namespace from which the per-project namespace is derived.
/// Hard-coded random v4 UUID; treat as a constant for backwards
/// compatibility of generated files.
const SYNTH_ROOT_NAMESPACE: Uuid = Uuid::from_bytes([
    0x5b, 0xb2, 0x3d, 0x5e, 0x4f, 0x9c, 0x4f, 0x47, 0x9a, 0xc1, 0xea, 0x9c, 0x4f, 0x2b, 0x4a, 0x7e,
]);

/// Per-project namespace derived from the board name. Pass the
/// returned UUID into [`derive_entity_uuid`] for every entity in the
/// export.
pub fn project_namespace(board_name: &str) -> Uuid {
    Uuid::new_v5(&SYNTH_ROOT_NAMESPACE, board_name.as_bytes())
}

/// Derive a UUID for one entity. `kind` is a short label such as
/// `"sheet"`, `"symbol"`, `"wire"`, `"lib_symbol"`. `name` is a
/// stable identifier within that kind — for symbols it's the
/// refdes; for wires, the net name plus endpoint indices; for
/// sheets, `"root"`.
pub fn derive_entity_uuid(project: &Uuid, kind: &str, name: &str) -> Uuid {
    let mut buf = String::with_capacity(kind.len() + 1 + name.len());
    buf.push_str(kind);
    buf.push(':');
    buf.push_str(name);
    Uuid::new_v5(project, buf.as_bytes())
}

/// Entity kind of a via the export puts beside a pad of a declared plane.
pub const PLANE_VIA: &str = "plane-via";
/// Entity kind of a via the export ties the ground pours with, and of a via the
/// design fixes: those are numbered from [`FIXED_VIA_BASE`].
pub const GROUND_VIA: &str = "ground-stitch-via";
/// Entity kind of a track, the stub from a plane pad to its via included.
pub const SEGMENT: &str = "segment";
/// Number of the first via the design fixes, clear of every via the export
/// places by itself.
pub const FIXED_VIA_BASE: usize = 1_000_000;

/// The UUIDs of the first `count` tracks and vias of each kind that the export
/// lays by itself so that a pad reaches its plane. A via the design fixes is
/// not one of them.
#[must_use]
pub fn plane_copper(board_name: &str, count: usize) -> std::collections::HashSet<String> {
    let project = project_namespace(board_name);
    [PLANE_VIA, GROUND_VIA, SEGMENT]
        .iter()
        .flat_map(|kind| {
            (0..count.min(FIXED_VIA_BASE))
                .map(move |i| derive_entity_uuid(&project, kind, &i.to_string()).to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_inputs_produce_same_uuid() {
        let p = project_namespace("hello");
        let a = derive_entity_uuid(&p, "symbol", "U1");
        let b = derive_entity_uuid(&p, "symbol", "U1");
        assert_eq!(a, b);
    }

    #[test]
    fn different_kinds_diverge() {
        let p = project_namespace("hello");
        let a = derive_entity_uuid(&p, "symbol", "U1");
        let b = derive_entity_uuid(&p, "wire", "U1");
        assert_ne!(a, b);
    }

    #[test]
    fn different_projects_diverge() {
        let p1 = project_namespace("hello");
        let p2 = project_namespace("world");
        let a = derive_entity_uuid(&p1, "symbol", "U1");
        let b = derive_entity_uuid(&p2, "symbol", "U1");
        assert_ne!(a, b);
    }

    #[test]
    fn root_namespace_is_stable() {
        // Pin the root namespace string so changes are caught by review.
        assert_eq!(
            SYNTH_ROOT_NAMESPACE.to_string(),
            "5bb23d5e-4f9c-4f47-9ac1-ea9c4f2b4a7e",
        );
    }
}
