// SPDX-License-Identifier: Apache-2.0

//! `synth fix` on a source holding non-ASCII bytes: a UTF-8 BOM or a
//! multi-byte character must not abort the process, and a patch after one
//! must still land on the bytes it names. BUG-011; the Latin-1 corruption
//! of non-ASCII *inside* a string is BUG-018 and is not asserted here.

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

use std::path::{Path, PathBuf};
use std::process::Output;

/// A scratch directory under `target/` that is removed when dropped.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fix_non_ascii_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fix_dry_run(name: &str, source: &str) -> Output {
    let scratch = Scratch::new(name);
    let path = scratch.0.join("case.synth");
    std::fs::write(&path, source).expect("write the source");
    registry_isolation::synth()
        .args(["fix", "--dry-run"])
        .arg(&path)
        .output()
        .expect("run synth fix")
}

fn assert_clean(out: &Output) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "fix failed:\n{stderr}");
    assert!(!stderr.contains("panicked"), "fix panicked:\n{stderr}");
}

#[test]
fn a_utf8_bom_is_removed() {
    let out = fix_dry_run("bom", "\u{feff}board \"bom\" {\n    layers 2\n}\n");
    assert_clean(&out);
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8 output"),
        "board \"bom\" {\n    layers 2\n}\n"
    );
}

/// The unterminated string's patch inserts a quote at `span.byte_end`, so the
/// result is the input plus one ASCII byte. `µ` is two bytes: an applier that
/// mixed character and byte offsets would land one byte early.
#[test]
fn a_patch_after_a_multibyte_comment_lands_on_its_bytes() {
    let out = fix_dry_run(
        "comment",
        "board \"b\" {\n    // \u{b5} comment\n    layers 2\n    revision \"v1\n}\n",
    );
    assert_clean(&out);
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8 output"),
        "board \"b\" {\n    // \u{b5} comment\n    layers 2\n    revision \"v1\"\n}\n"
    );
}

#[test]
fn ascii_only_source_takes_the_same_patch() {
    let out = fix_dry_run(
        "ascii",
        "board \"b\" {\n    // u comment\n    layers 2\n    revision \"v1\n}\n",
    );
    assert_clean(&out);
    assert_eq!(
        String::from_utf8(out.stdout).expect("utf-8 output"),
        "board \"b\" {\n    // u comment\n    layers 2\n    revision \"v1\"\n}\n"
    );
}

#[test]
fn non_ascii_inside_a_string_does_not_panic() {
    let out = fix_dry_run(
        "string",
        "board \"\u{3a9}\" {\n    layers 2\n    revision \"v1\n}\n",
    );
    assert_clean(&out);
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("revision \"v1\""),
        "the string patch did not apply: {out:?}"
    );
}
