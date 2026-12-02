// SPDX-License-Identifier: Apache-2.0

//! Keep a contributor's Tier-2 part registry out of a spawned `synth`.
//!
//! Test processes inherit the shell environment. A stale part in
//! `$XDG_DATA_HOME/synth/registry/parts` (or `$SYNTH_USER_REGISTRY_DIR`) shadows
//! the repo's reviewed part of the same id, so the child lowers from different
//! data and a board test fails on that machine only. Pointing the child at an
//! empty Tier-2 directory makes the run depend on the checkout alone.

use std::ffi::OsString;
use std::path::Path;

/// The environment that isolates one spawned `synth` from the user registry.
///
/// `scratch` is the test's own directory; the empty Tier-2 registry lives
/// inside it, so concurrent tests never share one.
pub fn envs(scratch: &Path) -> [(&'static str, OsString); 1] {
    let dir = scratch.join("empty-user-registry");
    std::fs::create_dir_all(&dir).expect("empty user registry dir");
    [("SYNTH_USER_REGISTRY_DIR", dir.into_os_string())]
}
