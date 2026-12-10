// SPDX-License-Identifier: Apache-2.0

//! Every `*-SYNTH-KICAD-10x-*` code the project importer emits has a docs
//! page, and every such page names a code the importer still emits.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("workspace root")
}

fn collect_codes(content: &str, out: &mut BTreeSet<String>) {
    for prefix in ["E-SYNTH-KICAD-10", "W-SYNTH-KICAD-10"] {
        let mut rest = content;
        while let Some(start) = rest.find(prefix) {
            let candidate = &rest[start..];
            let end = candidate
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .unwrap_or(candidate.len());
            out.insert(candidate[..end].to_string());
            rest = &candidate[end..];
        }
    }
}

#[test]
fn every_import_diagnostic_code_has_a_page_and_every_page_has_a_code() {
    let root = workspace_root();
    let source = root.join("crates/synth-kicad/src/project_import.rs");
    let module_dir = root.join("crates/synth-kicad/src/project_import");
    let docs_dir = root.join("docs/diagnostics");

    let mut emitted = BTreeSet::new();
    let mut sources = vec![source, root.join("crates/synth-kicad/src/copper.rs")];
    sources.extend(
        fs::read_dir(&module_dir)
            .expect("the importer module directory")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs")),
    );
    for path in &sources {
        let content = fs::read_to_string(path).expect("read importer source");
        collect_codes(&content, &mut emitted);
    }
    assert!(
        !emitted.is_empty(),
        "expected KICAD-10x codes in the importer source"
    );

    let mut documented = BTreeSet::new();
    for entry in fs::read_dir(&docs_dir)
        .expect("diagnostics docs dir")
        .flatten()
    {
        let path = entry.path();
        let Some(code) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".md"))
            .filter(|code| code.contains("SYNTH-KICAD-10"))
        else {
            continue;
        };
        let content = fs::read_to_string(&path).expect("read docs page");
        assert!(
            !content.trim().is_empty(),
            "empty docs page: {}",
            path.display()
        );
        documented.insert(code.to_string());
    }

    let missing: Vec<_> = emitted.difference(&documented).collect();
    let orphaned: Vec<_> = documented.difference(&emitted).collect();
    assert!(
        missing.is_empty(),
        "import diagnostics with no docs page: {missing:?}"
    );
    assert!(
        orphaned.is_empty(),
        "docs pages for codes the importer does not emit: {orphaned:?}"
    );
}
