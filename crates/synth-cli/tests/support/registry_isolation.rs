// SPDX-License-Identifier: Apache-2.0

//! Keep a contributor's Tier-2 part registry out of a spawned `synth`.
//!
//! Test processes inherit the shell environment. A part in
//! `$XDG_DATA_HOME/synth/registry/parts` (or `$SYNTH_USER_REGISTRY_DIR`) that
//! shadows the repo's reviewed part of the same id makes the child lower from
//! different data, so a board test fails on that machine only. Pointing the
//! child at an empty Tier-2 directory makes the run depend on the checkout
//! alone.

use std::ffi::OsString;

/// The environment that isolates one spawned `synth` from the user registry.
///
/// The empty directory is keyed by the test binary's process and is never
/// written, so parallel tests in one binary can share it.
pub fn envs() -> [(&'static str, OsString); 1] {
    let dir =
        std::env::temp_dir().join(format!("synth-empty-user-registry-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("empty user registry dir");
    [("SYNTH_USER_REGISTRY_DIR", dir.into_os_string())]
}
