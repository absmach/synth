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
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A test's own Tier-2 registry, empty when the test starts and removed when
/// it ends.
///
/// `synth import kicad` writes the parts it makes there and numbers a name
/// that is taken, so a registry shared between tests gives a part a number
/// that depends on which tests ran before.
struct Own(PathBuf);

impl Own {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "own-registry-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("the test's registry dir");
        Self(dir)
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

thread_local! {
    // Each test runs on a thread of its own.
    static OWN: Own = Own::new();
}

/// The environment that isolates one spawned `synth` from the contributor's
/// registries, so the run depends on the checkout alone, and on what the same
/// test wrote before.
pub fn envs() -> [(&'static str, OsString); 3] {
    // Under `target/`, never written, and shared by parallel tests.
    let empty = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-registry");
    std::fs::create_dir_all(&empty).expect("empty registry dir");
    [
        // Tier-2: no contributor overrides.
        (
            "SYNTH_USER_REGISTRY_DIR",
            OWN.with(|own| own.0.clone().into_os_string()),
        ),
        // Tier-1: an empty value counts as unset, so the checkout's
        // `registry/parts` is discovered from the cwd as usual ...
        ("SYNTH_REGISTRY", OsString::new()),
        // ... and a stale `synth registry install` copy is never the fallback.
        ("SYNTH_SHIPPED_REGISTRY_DIR", empty.into_os_string()),
    ]
}

/// A `synth` command that resolves parts from the checkout only.
pub fn synth() -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_synth"));
    command.envs(envs());
    command
}
