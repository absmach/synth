// SPDX-License-Identifier: Apache-2.0

//! Keep a contributor's part registries out of a spawned `synth`.
//!
//! Test processes inherit the shell environment. A part in
//! `$XDG_DATA_HOME/synth/registry/parts` (or `$SYNTH_USER_REGISTRY_DIR`) that
//! shadows the repo's reviewed part of the same id makes the child lower from
//! different data, and an exported `SYNTH_REGISTRY` replaces the checkout's
//! whole registry. Either makes a board test fail on that machine only.
//!
//! Spawn `synth` through [`synth`], never `Command::new` on the binary: the
//! guard test in `registry_isolation.rs` fails any test file that does.

#![allow(dead_code)]

use std::ffi::OsString;

/// The environment that isolates one spawned `synth` from the contributor's
/// registries, so the run depends on the checkout alone.
///
/// The empty Tier-2 directory lives under `target/` and is isolated per test
/// thread. Import tests may generate parts there; sharing it would let
/// concurrent tests affect one another's generated part identities.
pub fn envs() -> [(&'static str, OsString); 3] {
    let thread = std::thread::current();
    let test_name = thread.name().unwrap_or("test");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("empty-registry-{}-{test_name}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("empty registry dir");
    [
        // Tier-2: no contributor overrides.
        ("SYNTH_USER_REGISTRY_DIR", dir.clone().into_os_string()),
        // Tier-1: an empty value counts as unset, so the checkout's
        // `registry/parts` is discovered from the cwd as usual ...
        ("SYNTH_REGISTRY", OsString::new()),
        // ... and a stale `synth registry install` copy is never the fallback.
        ("SYNTH_SHIPPED_REGISTRY_DIR", dir.into_os_string()),
    ]
}

/// A `synth` command that resolves parts from the checkout only.
pub fn synth() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_synth"));
    command.envs(envs());
    command
}
