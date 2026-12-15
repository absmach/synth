// SPDX-License-Identifier: Apache-2.0

//! Import resolution — plan §4.3 step 1.
//!
//! Walks the `import "<path>"` statements at the top of a
//! [`ProgramAst`], loads each referenced file, parses it, recurses
//! into ITS imports, and merges the resulting board's statements
//! into the importing board. The imported file's `board` *name* is
//! discarded; only its statement list contributes.
//!
//! ## Safety
//!
//! Import handling is the most filesystem-exposed surface in the
//! compiler, so per plan §12.2 we enforce:
//!
//! - **Sandboxed paths.** No absolute paths. No `..` segments.
//!   Every import must resolve under a caller-provided root.
//! - **File-size cap.** [`MAX_IMPORT_SIZE`] bytes (1 MB). Larger
//!   files emit `E-SYNTH-IMPORT-003` and are not loaded.
//! - **Bounded recursion.** [`MAX_IMPORT_DEPTH`] levels. Beyond
//!   that, `E-SYNTH-IMPORT-004`.
//! - **Cycle detection.** A file in the active load stack errors
//!   with `E-SYNTH-IMPORT-005`; an already-finished load is a no-op
//!   (the same file imported twice contributes only once).
//!
//! ## Pluggable loader
//!
//! [`ImportLoader`] abstracts filesystem access so the same code
//! path works on `wasm32-unknown-unknown` (where `std::fs` isn't
//! available) using an in-memory loader.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use synth_ast::{BoardAst, ImportAst, ProgramAst};
use synth_diagnostics::{Diagnostic, DiagnosticBuilder, Location, Severity, Span};

/// Maximum file size accepted by the import resolver. Plan §12.2.
pub const MAX_IMPORT_SIZE: usize = 1_000_000;

/// Maximum import-chain depth before we abort.
pub const MAX_IMPORT_DEPTH: usize = 16;

/// Filesystem (or in-memory) source for import resolution. Returns
/// the file contents on success, or an error to be converted into
/// a structured diagnostic.
pub trait ImportLoader {
    /// Load the content at `relative_path`. The path is guaranteed
    /// to have already passed sandbox validation by the resolver.
    fn load(&self, relative_path: &str) -> Result<String, ImportLoadError>;

    /// The path diagnostics should report for `relative_path`: the
    /// same path the loader opens. Defaults to the import string
    /// itself for loaders with no filesystem location.
    fn resolved_path(&self, relative_path: &str) -> String {
        relative_path.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportLoadError {
    NotFound,
    TooLarge { actual: usize },
    Io(String),
}

/// Filesystem-backed loader rooted at a directory. Reads files
/// relative to the root. Used by the CLI; not available on
/// `wasm32-unknown-unknown`.
#[derive(Debug)]
pub struct FsImportLoader {
    pub root: PathBuf,
}

impl ImportLoader for FsImportLoader {
    fn resolved_path(&self, relative_path: &str) -> String {
        self.root.join(relative_path).to_string_lossy().into_owned()
    }

    fn load(&self, relative_path: &str) -> Result<String, ImportLoadError> {
        let full = self.root.join(relative_path);
        let metadata = std::fs::metadata(&full).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ImportLoadError::NotFound
            } else {
                ImportLoadError::Io(e.to_string())
            }
        })?;
        let len = metadata.len() as usize;
        if len > MAX_IMPORT_SIZE {
            return Err(ImportLoadError::TooLarge { actual: len });
        }
        std::fs::read_to_string(&full).map_err(|e| ImportLoadError::Io(e.to_string()))
    }
}

/// In-memory loader for tests and the WASM build. Map of
/// `relative_path` → file contents.
#[derive(Debug, Default)]
pub struct MemoryImportLoader {
    files: HashMap<String, String>,
}

impl MemoryImportLoader {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.files.insert(path.into(), content.into());
    }
}

impl ImportLoader for MemoryImportLoader {
    fn load(&self, relative_path: &str) -> Result<String, ImportLoadError> {
        let content = self
            .files
            .get(relative_path)
            .ok_or(ImportLoadError::NotFound)?;
        if content.len() > MAX_IMPORT_SIZE {
            return Err(ImportLoadError::TooLarge {
                actual: content.len(),
            });
        }
        Ok(content.clone())
    }
}

#[derive(Debug)]
pub struct ResolveResult {
    /// The resulting [`ProgramAst`] with all imports inlined and
    /// the top-level `imports` field cleared.
    pub program: ProgramAst,
    /// Every diagnostic emitted during resolution, anchored to the
    /// `import "..."` source span that triggered it.
    pub diagnostics: Vec<Diagnostic>,
    /// Top-level statements contributed by imported files, with the file
    /// they were parsed from. Their spans are byte offsets into that file,
    /// not the root, so a consumer that rewrites source must not apply them
    /// to the root (see `synth_diagnostics::Patch`).
    pub imported_spans: Vec<(String, Span)>,
}

/// Recursively resolve every import in `program` using `loader`,
/// producing a single flattened [`ProgramAst`] whose `imports`
/// list is empty and whose `board.statements` has been augmented
/// with the imported files' statements (prepended in import order).
///
/// Idempotent under diamonds: if file `lib` is reachable from
/// multiple imports (e.g. `a` and `b` both import `lib`), its
/// statements are emitted exactly once. The first path to reach
/// it wins; later paths find it in the `emitted` set and skip
/// silently.
///
/// `file` is the diagnostic location anchor for the *root* file
/// (typically the path the user passed to `synth validate`).
pub fn resolve(program: &ProgramAst, loader: &dyn ImportLoader, file: &str) -> ResolveResult {
    let mut diagnostics = Vec::new();
    let mut imported_spans = Vec::new();
    let mut active = HashSet::new();
    let mut emitted: HashSet<String> = HashSet::new();
    let resolved_program = resolve_inner(
        program,
        loader,
        file,
        0,
        &mut active,
        &mut emitted,
        &mut diagnostics,
        &mut imported_spans,
    );
    ResolveResult {
        program: resolved_program,
        diagnostics,
        imported_spans,
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_inner(
    program: &ProgramAst,
    loader: &dyn ImportLoader,
    file: &str,
    depth: usize,
    active: &mut HashSet<String>,
    emitted: &mut HashSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
    imported_spans: &mut Vec<(String, Span)>,
) -> ProgramAst {
    let mut imported_statements: Vec<synth_ast::StatementAst> = Vec::new();

    for import in &program.imports {
        if let Some(stmts) = load_one_import(
            import,
            loader,
            file,
            depth,
            active,
            emitted,
            diagnostics,
            imported_spans,
        ) {
            imported_statements.extend(stmts);
        }
    }

    // This file's own statements carry offsets into this file. The root's
    // are indexed by the root id; record the rest so a rewriter can tell
    // whose bytes a merged span means.
    if depth > 0 {
        for statement in &program.board.statements {
            imported_spans.push((file.to_string(), statement.span()));
        }
    }

    // Imported statements come BEFORE the importing board's own
    // statements — establishes "library context" before "design body".
    let mut merged = imported_statements;
    merged.extend(program.board.statements.iter().cloned());

    ProgramAst {
        imports: Vec::new(),
        board: BoardAst {
            name: program.board.name.clone(),
            statements: merged,
            span: program.board.span,
        },
        span: program.span,
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn load_one_import(
    import: &ImportAst,
    loader: &dyn ImportLoader,
    file: &str,
    depth: usize,
    active: &mut HashSet<String>,
    emitted: &mut HashSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
    imported_spans: &mut Vec<(String, Span)>,
) -> Option<Vec<synth_ast::StatementAst>> {
    let path = import.path.clone();

    // Sandbox: reject absolute paths and any `..` segments.
    if let Some(err) = sandbox_violation(&path) {
        diagnostics.push(
            diag(
                "E-SYNTH-IMPORT-002",
                "import path escapes sandbox",
                import.span,
                file,
                format!("`{path}` rejected: {err}"),
            )
            .build(),
        );
        return None;
    }

    if depth >= MAX_IMPORT_DEPTH {
        diagnostics.push(
            diag(
                "E-SYNTH-IMPORT-004",
                "import recursion limit exceeded",
                import.span,
                file,
                format!("depth {depth} reached at import `{path}`"),
            )
            .build(),
        );
        return None;
    }

    if active.contains(&path) {
        diagnostics.push(
            diag(
                "E-SYNTH-IMPORT-005",
                "import cycle detected",
                import.span,
                file,
                format!("`{path}` is already being loaded further up the chain"),
            )
            .build(),
        );
        return None;
    }

    // Idempotency: if this file has already been emitted via
    // another import path, skip it silently. Diamond imports
    // contribute their statements exactly once.
    if emitted.contains(&path) {
        return Some(Vec::new());
    }

    let source = match loader.load(&path) {
        Ok(s) => s,
        Err(ImportLoadError::NotFound) => {
            diagnostics.push(
                diag(
                    "E-SYNTH-IMPORT-001",
                    "imported file not found",
                    import.span,
                    file,
                    format!("`{path}` could not be loaded"),
                )
                .build(),
            );
            return None;
        }
        Err(ImportLoadError::TooLarge { actual }) => {
            diagnostics.push(
                diag(
                    "E-SYNTH-IMPORT-003",
                    "imported file exceeds the size cap",
                    import.span,
                    file,
                    format!("`{path}` is {actual} bytes, cap is {MAX_IMPORT_SIZE} bytes"),
                )
                .build(),
            );
            return None;
        }
        Err(ImportLoadError::Io(msg)) => {
            diagnostics.push(
                diag(
                    "E-SYNTH-IMPORT-001",
                    "imported file could not be read",
                    import.span,
                    file,
                    format!("`{path}`: {msg}"),
                )
                .build(),
            );
            return None;
        }
    };

    // Parse the imported file under the path the loader opened, so its
    // diagnostics resolve on their own from any working directory.
    let resolved = loader.resolved_path(&path);
    let inner_parse = synth_parser::parse(&source, resolved.clone());
    for d in &inner_parse.diagnostics {
        diagnostics.push(d.clone());
    }
    let Some(inner_ast) = inner_parse.ast else {
        // Parse failure — we already pushed the parser's diagnostics
        // through. Don't synthesize an additional one.
        return None;
    };

    active.insert(path.clone());
    let resolved_inner = resolve_inner(
        &inner_ast,
        loader,
        &resolved,
        depth + 1,
        active,
        emitted,
        diagnostics,
        imported_spans,
    );
    active.remove(&path);
    emitted.insert(path.clone());

    // Import boundary as an implicit sheet: every file is a split
    // boundary (§P26). Components declared in the imported file land
    // on a sheet named after the file stem, so a large board splits
    // along file lines exactly like it splits along `sheet` blocks.
    // Explicit `sheet` blocks inside the file keep their own names
    // (lowering prefers the innermost sheet), and files contributing
    // no statements produce no sheet. Small boards never split, so
    // for them this is annotation-only and layout/export are
    // byte-identical to the pre-boundary behavior.
    let stmts = resolved_inner.board.statements;
    if stmts.is_empty() {
        return Some(stmts);
    }
    let sheet_name = Path::new(&path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&path)
        .to_string();
    let wrapper = synth_ast::StatementAst::Sheet(synth_ast::SheetStmt {
        name: sheet_name,
        statements: stmts,
        span: import.span,
    });
    Some(vec![wrapper])
}

fn sandbox_violation(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("empty path");
    }
    let p = Path::new(path);
    if p.is_absolute() {
        return Some("absolute paths not allowed");
    }
    for component in p.components() {
        use std::path::Component;
        match component {
            Component::ParentDir => return Some("`..` segments not allowed"),
            Component::Prefix(_) | Component::RootDir => return Some("absolute paths not allowed"),
            _ => {}
        }
    }
    None
}

fn diag(code: &str, title: &str, span: Span, file: &str, found: String) -> DiagnosticBuilder {
    DiagnosticBuilder::new(code, Severity::Error, title)
        .location(Location::from_span(file.to_string(), span))
        .found(found)
        .explanation_url(format!("synth.docs/diagnostics/{code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> ProgramAst {
        synth_parser::parse(src, "main.synth").ast.expect("parse")
    }

    #[test]
    fn empty_imports_passes_through() {
        let p = parse(r#"board "x" { layers 2 }"#);
        let r = resolve(&p, &MemoryImportLoader::new(), "main.synth");
        assert!(r.diagnostics.is_empty());
        assert_eq!(r.program.board.statements.len(), 1);
    }

    #[test]
    fn imports_get_inlined() {
        let p = parse(
            r#"
            import "lib.synth"
            board "main" { layers 4 }
        "#,
        );
        let mut loader = MemoryImportLoader::new();
        loader.insert("lib.synth", r#"board "lib" { manufacturer "jlcpcb" }"#);
        let r = resolve(&p, &loader, "main.synth");
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        // imported manufacturer + own layers = 2 statements; the
        // import arrives wrapped in its file-boundary sheet.
        assert_eq!(r.program.board.statements.len(), 2);
        assert!(r.program.imports.is_empty());
        // Imported statements first, then own statements.
        let synth_ast::StatementAst::Sheet(sheet) = &r.program.board.statements[0] else {
            panic!("import must arrive in its file-boundary sheet");
        };
        assert_eq!(sheet.name, "lib");
        assert!(matches!(
            sheet.statements[0],
            synth_ast::StatementAst::Manufacturer(_)
        ));
        assert!(matches!(
            r.program.board.statements[1],
            synth_ast::StatementAst::Layers(_)
        ));
    }

    #[test]
    fn missing_import_emits_import_001() {
        let p = parse(
            r#"
            import "missing.synth"
            board "x" {}
        "#,
        );
        let r = resolve(&p, &MemoryImportLoader::new(), "main.synth");
        assert!(r.diagnostics.iter().any(|d| d.code == "E-SYNTH-IMPORT-001"));
    }

    #[test]
    fn parent_dir_segment_emits_import_002() {
        let p = parse(
            r#"
            import "../etc/passwd"
            board "x" {}
        "#,
        );
        let r = resolve(&p, &MemoryImportLoader::new(), "main.synth");
        assert!(r.diagnostics.iter().any(|d| d.code == "E-SYNTH-IMPORT-002"));
    }

    #[test]
    fn absolute_path_emits_import_002() {
        let p = parse(
            r#"
            import "/etc/passwd"
            board "x" {}
        "#,
        );
        let r = resolve(&p, &MemoryImportLoader::new(), "main.synth");
        assert!(r.diagnostics.iter().any(|d| d.code == "E-SYNTH-IMPORT-002"));
    }

    #[test]
    fn oversized_file_emits_import_003() {
        let p = parse(
            r#"
            import "big.synth"
            board "x" {}
        "#,
        );
        let mut loader = MemoryImportLoader::new();
        loader.insert("big.synth", "x".repeat(MAX_IMPORT_SIZE + 1));
        let r = resolve(&p, &loader, "main.synth");
        assert!(r.diagnostics.iter().any(|d| d.code == "E-SYNTH-IMPORT-003"));
    }

    #[test]
    fn cycle_detected_emits_import_005() {
        let p = parse(
            r#"
            import "a.synth"
            board "main" {}
        "#,
        );
        let mut loader = MemoryImportLoader::new();
        loader.insert(
            "a.synth",
            r#"
            import "b.synth"
            board "a" {}
        "#,
        );
        loader.insert(
            "b.synth",
            r#"
            import "a.synth"
            board "b" {}
        "#,
        );
        let r = resolve(&p, &loader, "main.synth");
        assert!(r.diagnostics.iter().any(|d| d.code == "E-SYNTH-IMPORT-005"));
    }

    fn count_layers(stmts: &[synth_ast::StatementAst]) -> usize {
        stmts
            .iter()
            .map(|s| match s {
                synth_ast::StatementAst::Layers(_) => 1,
                synth_ast::StatementAst::Sheet(sheet) => count_layers(&sheet.statements),
                synth_ast::StatementAst::Group(group) => count_layers(&group.statements),
                _ => 0,
            })
            .sum()
    }

    fn scratch_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("synth-ir-imports-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn imported_parse_diagnostic_uses_the_loader_resolved_path() {
        let dir = scratch_dir("parse-path");
        std::fs::write(dir.join("sub.synth"), "board \"sub\" { layers oops }")
            .expect("write imported file");
        let p = parse("import \"sub.synth\"\nboard \"main\" { layers 2 }");
        let loader = FsImportLoader { root: dir.clone() };
        let root = dir.join("main.synth");
        let r = resolve(&p, &loader, &root.to_string_lossy());
        let diagnostic = r
            .diagnostics
            .iter()
            .find(|d| d.code == "E-SYNTH-PARSE-017")
            .expect("imported parse diagnostic");
        let location = diagnostic.location.as_ref().expect("location");
        assert_eq!(location.file, dir.join("sub.synth").to_string_lossy());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn nested_import_parse_diagnostic_keeps_the_nested_resolved_path() {
        let dir = scratch_dir("nested-path");
        std::fs::create_dir_all(dir.join("lib")).expect("lib dir");
        std::fs::write(
            dir.join("lib/one.synth"),
            "import \"two.synth\"\nboard \"one\" { layers 2 }",
        )
        .expect("write one");
        std::fs::write(dir.join("two.synth"), "board \"two\" { layers oops }").expect("write two");
        let p = parse("import \"lib/one.synth\"\nboard \"main\" { layers 2 }");
        let loader = FsImportLoader { root: dir.clone() };
        let root = dir.join("main.synth");
        let r = resolve(&p, &loader, &root.to_string_lossy());
        let diagnostic = r
            .diagnostics
            .iter()
            .find(|d| d.code == "E-SYNTH-PARSE-017")
            .expect("nested parse diagnostic");
        let location = diagnostic.location.as_ref().expect("location");
        assert_eq!(location.file, dir.join("two.synth").to_string_lossy());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn nested_import_error_is_anchored_to_its_resolved_file() {
        let dir = scratch_dir("nested-missing");
        std::fs::create_dir_all(dir.join("lib")).expect("lib dir");
        std::fs::write(
            dir.join("lib/one.synth"),
            "import \"missing.synth\"\nboard \"one\" { layers 2 }",
        )
        .expect("write one");
        let p = parse("import \"lib/one.synth\"\nboard \"main\" { layers 2 }");
        let loader = FsImportLoader { root: dir.clone() };
        let root = dir.join("main.synth");
        let r = resolve(&p, &loader, &root.to_string_lossy());
        let diagnostic = r
            .diagnostics
            .iter()
            .find(|d| d.code == "E-SYNTH-IMPORT-001")
            .expect("missing nested import diagnostic");
        let location = diagnostic.location.as_ref().expect("location");
        assert_eq!(location.file, dir.join("lib/one.synth").to_string_lossy());
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn diamond_import_loads_once() {
        // a imports lib, b imports lib, main imports a and b.
        // lib's statements should appear only once.
        let p = parse(
            r#"
            import "a.synth"
            import "b.synth"
            board "main" {}
        "#,
        );
        let mut loader = MemoryImportLoader::new();
        loader.insert(
            "a.synth",
            r#"
            import "lib.synth"
            board "a" {}
        "#,
        );
        loader.insert(
            "b.synth",
            r#"
            import "lib.synth"
            board "b" {}
        "#,
        );
        loader.insert("lib.synth", r#"board "lib" { layers 4 }"#);
        let r = resolve(&p, &loader, "main.synth");
        assert!(r.diagnostics.is_empty(), "{:?}", r.diagnostics);
        // Diamond import: the lib's `layers 4` should appear once,
        // not twice. The cache absorbs the second resolution (inside
        // its file-boundary sheet).
        assert_eq!(count_layers(&r.program.board.statements), 1);
    }
}
