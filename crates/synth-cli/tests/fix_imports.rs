// SPDX-License-Identifier: Apache-2.0

//! `synth fix` rewrites only the file a patch's byte offsets belong to.
//!
//! A patch is a total function on its own file's bytes
//! (`synth_diagnostics::Patch`). Diagnostics raised while resolving imports
//! carry the imported file's offsets; applying them to the root file rewrote
//! `board "main"` into `board "m}ain"` and exited 0 (BUG-009).

use std::path::{Path, PathBuf};

#[path = "support/registry_isolation.rs"]
mod registry_isolation;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

/// A scratch directory under `target/`, removed on success.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("fix_imports_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, content).expect("write fixture");
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_fix(root: &Path, path: &Path) -> std::process::Output {
    registry_isolation::synth()
        .arg("fix")
        .arg(path)
        .current_dir(root)
        .output()
        .expect("run synth fix")
}

/// The imported file never parses, so its closing-brace fix carries
/// `sub.synth` offsets. The root file must come back byte-identical and the
/// run must not claim success.
#[test]
fn a_fix_for_an_imported_files_parse_error_does_not_touch_the_root() {
    let scratch = Scratch::new("parse_error");
    scratch.write("sub.synth", "board \"sub\" {\n    layers 4\n");
    let main = scratch.write(
        "main.synth",
        "import \"sub.synth\"\nboard \"main\" {\n    layers 2\n    component R1: resistor \"r_generic_0805\" value \"1k\"\n    component R2: resistor \"r_generic_0805\" value \"1k\"\n    connect R1.p1 -> R2.p1\n}\n",
    );
    let before = std::fs::read(&main).expect("read root");

    let out = run_fix(&workspace_root(), &main);

    assert_eq!(
        std::fs::read(&main).expect("read root"),
        before,
        "synth fix rewrote the root from an imported file's offsets\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "the imported patch was refused, so the run is not clean\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A well-formed import contributes statements whose spans belong to
/// `sub.synth`; ERC findings on them are anchored to the root file id today,
/// so only the spans reveal the owner. The root must stay byte-identical.
#[test]
fn a_fix_for_an_imported_statement_does_not_touch_the_root() {
    let scratch = Scratch::new("imported_statement");
    scratch.write(
        "sub.synth",
        "board \"sub\" {\n    layers 4\n    component R9: resistor \"r_generic_0805\" value \"1k\"\n    connect R9.p1 -> R9.p1\n}\n",
    );
    let main = scratch.write(
        "main.synth",
        "import \"sub.synth\"\nboard \"main\" {\n    layers 2\n    component R1: resistor \"r_generic_0805\" value \"1k\"\n    component R2: resistor \"r_generic_0805\" value \"1k\"\n    connect R1.p1 -> R2.p1\n}\n",
    );
    let before = std::fs::read(&main).expect("read root");

    let out = run_fix(&workspace_root(), &main);

    assert_eq!(
        std::fs::read(&main).expect("read root"),
        before,
        "synth fix rewrote the root from an imported statement's span\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "the imported patch was refused, so the run is not clean\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The refused patch's own file can still be fixed by naming it.
#[test]
fn the_imported_file_can_be_fixed_by_running_fix_on_it() {
    let scratch = Scratch::new("fix_import_directly");
    let sub = scratch.write("sub.synth", "board \"sub\" {\n    layers 4\n");

    let out = run_fix(&workspace_root(), &sub);

    assert!(
        out.status.success(),
        "fixing the imported file directly failed\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let fixed = std::fs::read_to_string(&sub).expect("read imported file");
    assert!(
        fixed.trim_end().ends_with('}'),
        "closing brace not added: {fixed:?}"
    );
}

/// Refusing an import's patch must not refuse the root's own: the root keeps
/// getting fixed, and the run reports that work remains in the import.
#[test]
fn a_refused_import_patch_does_not_stop_the_roots_own_fix() {
    let scratch = Scratch::new("mixed_owners");
    scratch.write("sub.synth", "board \"sub\" {\n    layers 4\n");
    let main = scratch.write(
        "main.synth",
        "import \"sub.synth\"\nboard \"main\" {\n    layers 2\n    component R1: resistor \"r_generic_0805\" value \"1k\"\n    component R2: resistor \"r_generic_0805\" value \"1k\"\n    connect R1.p1 -> R1.p1\n}\n",
    );

    let out = run_fix(&workspace_root(), &main);

    let fixed = std::fs::read_to_string(&main).expect("read root");
    assert!(
        fixed.contains("connect R1.p1 -> R2.p2 -> R1.p1"),
        "the root's own patch was not applied: {fixed:?}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !out.status.success(),
        "the imported patch was refused, so the run is not clean\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The root's own parse error is a root patch even when an imported file is
/// valid and long enough that the root's offset lands inside one of its
/// statements. The fix must still apply to the root.
#[test]
fn a_root_parse_error_is_fixed_even_with_a_long_valid_import() {
    let scratch = Scratch::new("root_error_long_import");
    let lib = "board \"lib\" {\n    layers 2\n    component R1: resistor \"r_generic_0805\" value \"1k\"\n    component R2: resistor \"r_generic_0805\" value \"1k\"\n    connect R1.p1 -> R2.p1\n}\n";
    scratch.write("lib.synth", lib);
    let main = scratch.write(
        "main.synth",
        "import \"lib.synth\"\nboard \"root\" {\n    layers 2\n",
    );

    let out = run_fix(&workspace_root(), &main);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("refusing"),
        "a root parse error must not be refused: {stderr}"
    );
    let after = std::fs::read_to_string(&main).expect("read root");
    assert!(
        after.trim_end().ends_with('}'),
        "the root's missing brace must be added: {after}"
    );
}
